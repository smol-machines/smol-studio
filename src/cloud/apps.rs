use super::*;
use crate::app_routes::{Request as AppRequest, Resource};

mod maintenance;
#[cfg(all(test, unix))]
mod tests;

enum CloudAppFailureScope {
    Account,
    Machine(String),
    Port(Resource, u16),
}

impl Backend {
    pub(super) fn hold_move_apps(
        &mut self,
        record: &crate::machine_transfer::Record,
    ) -> Result<()> {
        let source = Resource::local(
            &record.plan.runtime,
            &record.plan.source.name,
            record.plan.source.created_at,
        )?;
        self.apps()?.hold(&source, &record.id)
    }
    pub(super) fn finish_move_apps(
        &mut self,
        record: &crate::machine_transfer::Record,
    ) -> Result<()> {
        let source = Resource::local(
            &record.plan.runtime,
            &record.plan.source.name,
            record.plan.source.created_at,
        )?;
        let destination = Resource::Cloud {
            endpoint: record.plan.endpoint.clone(),
            account: record.plan.account.clone(),
            id: record
                .machine_id
                .clone()
                .ok_or("Missing transferred machine identity.")?,
        };
        let mut apps = self.apps()?;
        apps.hand_off(&source, &destination, &record.id)?;
        let ports = apps.ports(&destination);
        drop(apps);
        if !ports.is_empty() {
            let identity: Identity =
                decode(&self.request(Method::GET, "/v1/me", Some(&record.plan.account), None)?)?;
            if identity.tenant_id.as_deref() != Some(record.plan.account.as_str())
                || !identity.allows("machine:read")
                || !identity.allows("machine:exec")
            {
                self.suspend_cloud_apps()?;
                return Err(
                    "The destination account cannot open the transferred app addresses.".into(),
                );
            }
            // The transfer verified this account; don't retain routes from a
            // previously selected account while activating its destination.
            if self.app_account.as_deref() != Some(record.plan.account.as_str()) {
                self.reset_cloud_apps()?;
                self.app_tenant = Some(record.plan.account.clone());
                self.app_account = Some(record.plan.account.clone());
            }
            let client = self.transfer_client(&record.plan)?;
            for port in ports {
                let url = self.apps()?.cloud(&destination, port, &client)?;
                let Resource::Cloud { id, .. } = &destination else {
                    unreachable!()
                };
                let request = AppRequest::Cloud {
                    tenant: self.app_tenant.clone(),
                    id: id.clone(),
                    guest: port,
                };
                self.remember_cloud_app(request, url);
            }
        }
        Ok(())
    }
    pub(super) fn hold_return_apps(
        &mut self,
        record: &crate::machine_return::Record,
    ) -> Result<()> {
        let source = Resource::Cloud {
            endpoint: record.plan.endpoint.clone(),
            account: record.plan.account.clone(),
            id: record.plan.source.id.clone(),
        };
        self.apps()?.hold(&source, &record.id)
    }
    pub(super) fn finish_return_apps(
        &mut self,
        record: &crate::machine_return::Record,
    ) -> Result<()> {
        let source = Resource::Cloud {
            endpoint: record.plan.endpoint.clone(),
            account: record.plan.account.clone(),
            id: record.plan.source.id.clone(),
        };
        let destination = Resource::local(
            &record.plan.runtime,
            &record.plan.local_name,
            record
                .local_created_at
                .ok_or("Missing local machine identity.")?,
        )?;
        let mut apps = self.apps()?;
        apps.hand_off(&source, &destination, &record.id)?;
        for guest in apps.ports(&destination) {
            let port = record
                .plan
                .ports
                .iter()
                .find(|p| p.guest == guest && p.protocol == "tcp" && p.host != 0)
                .ok_or("The returned app port is no longer published.")?;
            apps.local(
                &destination,
                guest,
                port.host,
                record
                    .local_pid
                    .ok_or("Missing returned machine process identity.")?,
            )?;
        }
        Ok(())
    }
    pub(super) fn suspend_cloud_apps(&mut self) -> Result<()> {
        self.apps.suspend_cloud()
    }
    pub(super) fn select_app_account(&mut self, tenant: Option<&str>) -> Result<()> {
        if self.app_tenant.as_deref() != tenant {
            self.reset_cloud_apps()?;
            self.app_tenant = tenant.map(str::to_owned);
        }
        Ok(())
    }
    pub(super) fn apps(&self) -> Result<crate::app_routes::Guard<'_>> {
        self.apps
            .load_lasting(self.transfer_root.with_file_name("app-routes.json"))
    }

    pub(super) fn open_app(&mut self, request: AppRequest, copy: bool) -> Result<Event> {
        let result = self.app_url(&request);
        let url = match result {
            Ok(url) => url,
            Err(error) => {
                match &request {
                    AppRequest::Local { runtime, name, .. } => {
                        self.apps.suspend_local(runtime, name)?
                    }
                    // Cloud failures are scoped after account and machine
                    // verification in app_url; one failed app is not an outage
                    // of every other environment in the selected account.
                    AppRequest::Cloud { .. } => {}
                }
                return Err(error);
            }
        };
        let url = self
            .apps
            .named_apps()
            .wait_url(&url, std::time::Duration::from_secs(2));
        Ok(Event::AppOpened { request, url, copy })
    }

    fn app_url(&mut self, request: &AppRequest) -> Result<String> {
        let url = match request {
            AppRequest::Local {
                runtime,
                name,
                pid,
                guest,
            } => {
                let bytes = crate::runtime::capture(
                    &mut runtime.command(&crate::model::Operation::ReadSettings(name.clone()))?,
                    Duration::from_secs(20),
                    4 * 1024 * 1024,
                    &std::sync::atomic::AtomicBool::new(false),
                )?;
                let settings = crate::machine_settings::Settings::parse(&bytes, name)?;
                let status: Value = decode(&bytes)?;
                if settings.state != "running"
                    || pid.is_none()
                    || status["pid"].as_u64() != pid.map(u64::from)
                {
                    return Err(
                        "This machine changed or stopped. Refresh it before opening its app."
                            .into(),
                    );
                }
                let port = settings
                    .port_mappings
                    .iter()
                    .find(|port| {
                        port.guest == *guest
                            && port.protocol == crate::machine_settings::Protocol::Tcp
                            && port.host != 0
                    })
                    .ok_or("This TCP app port is no longer published. Refresh the machine.")?;
                let resource = Resource::local(runtime, name, settings.created_at)?;
                self.apps()?
                    .local(&resource, *guest, port.host, pid.unwrap())?
            }
            AppRequest::Cloud { tenant, id, guest } => {
                segment(id)?;
                if let Some(tenant) = tenant {
                    segment(tenant)?;
                }
                if *guest == 0 {
                    return Err("Choose a published app port.".into());
                }
                let mut scope = CloudAppFailureScope::Account;
                let result: Result<String> = (|| {
                    self.select_app_account(tenant.as_deref())?;
                    let identity: Identity =
                        decode(&self.request(Method::GET, "/v1/me", tenant.as_deref(), None)?)?;
                    if tenant.is_some() && identity.tenant_id != *tenant
                        || !identity.allows("machine:read")
                        || !identity.allows("machine:exec")
                    {
                        return Err("This account cannot open the selected machine's apps.".into());
                    }
                    let account = identity
                        .tenant_id
                        .ok_or("This sign-in has no machine account.")?;
                    // The default account can change even when the caller's
                    // tenant remains None; old destinations must be revoked.
                    if self.app_account.as_deref() != Some(account.as_str()) {
                        self.reset_cloud_apps()?;
                        self.app_account = Some(account.clone());
                    }
                    let credentials = match &self.cli {
                        Some(cli) => cli.clone(),
                        None => Credentials::new(self.endpoint.clone(), self.token(false)?),
                    };
                    let client = smol_cloud::blocking::Client::new(credentials)
                        .and_then(|client| client.with_tenant(&account))
                        .map_err(super::move_machine::cloud_error)?;
                    scope = CloudAppFailureScope::Machine(id.clone());
                    let machine = client.machine(id).map_err(|error| {
                        if matches!(error.status(), Some(401 | 403)) {
                            scope = CloudAppFailureScope::Account;
                        }
                        super::move_machine::cloud_error(error)
                    })?;
                    if machine.id != *id || !machine.is_started() || !machine.is_ready() {
                        return Err(
                            "The cloud app is not ready on that port. Refresh the machine.".into(),
                        );
                    }
                    let resource = Resource::Cloud {
                        endpoint: self.endpoint.clone(),
                        account: account.clone(),
                        id: id.clone(),
                    };
                    scope = CloudAppFailureScope::Port(resource.clone(), *guest);
                    if !machine.ports.iter().any(|port| port.port == *guest) {
                        return Err(
                            "This cloud app port is no longer published. Refresh the machine."
                                .into(),
                        );
                    }
                    let url = self.apps()?.cloud(&resource, *guest, &client)?;
                    self.remember_cloud_app(request.clone(), url.clone());
                    Ok(url)
                })();
                if let Err(error) = &result {
                    self.fail_cloud_app(scope, error)?;
                }
                result?
            }
        };
        Ok(url)
    }

    fn fail_cloud_app(&mut self, scope: CloudAppFailureScope, error: &str) -> Result<()> {
        let (id, guest) = match scope {
            CloudAppFailureScope::Account => {
                self.fail_cloud_apps(error);
                return Ok(());
            }
            CloudAppFailureScope::Machine(id) => {
                self.apps.suspend_cloud_machine(&self.endpoint, &id)?;
                (id, None)
            }
            CloudAppFailureScope::Port(resource, guest) => {
                self.apps()?.suspend_app(&resource, guest)?;
                let Resource::Cloud { id, .. } = resource else {
                    unreachable!()
                };
                (id, Some(guest))
            }
        };
        for status in &mut self.app_status {
            if matches!(&status.request, AppRequest::Cloud { id: current, guest: port, .. }
                if current == &id && guest.is_none_or(|guest| guest == *port))
            {
                status.error = Some(error.into());
            }
        }
        Ok(())
    }
}
