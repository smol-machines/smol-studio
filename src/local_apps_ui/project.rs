use super::*;
use smol_studio::{
    app_gateway::{discovery::App, session::State},
    compose::{Container, Project},
};

/// Use only currently published routes belonging to running services in this
/// project. Jobs, other projects and ambiguous process generations stay out.
fn apps<'a>(project: &'a Project, state: &'a State) -> Vec<(&'a Container, Vec<&'a App>)> {
    // Keep rows stable while discovery updates. The card disables their actions
    // until publication completes; failed and ambiguous routes still disappear.
    let display_state = State {
        refreshing: false,
        ..state.clone()
    };
    let published = menu::links(&display_state);
    let generations: std::collections::HashMap<_, _> = published
        .iter()
        .map(|link| (link.container.as_str(), link.started_at.as_str()))
        .collect();
    let mut grouped = std::collections::HashMap::<&str, Vec<&App>>::new();
    for app in &state.snapshot.apps {
        if generations.get(app.container.as_str()) == Some(&app.started_at.as_str()) {
            grouped.entry(&app.container).or_default().push(app);
        }
    }
    let mut services = Vec::new();
    for container in &project.containers {
        if container.state != "running" || container.is_job() || container.project != project.name {
            continue;
        }
        let mut addresses = grouped.remove(container.id.as_str()).unwrap_or_default();
        let primary = smol_studio::app_gateway::discovery::container_address(&container.name);
        addresses.sort_by(|a, b| {
            (b.name == primary)
                .cmp(&(a.name == primary))
                .then(a.name.as_str().cmp(b.name.as_str()))
        });
        if !addresses.is_empty() {
            services.push((container, addresses));
        }
    }
    services
        .sort_by(|(a, _), (b, _)| (&a.service, &a.name, &a.id).cmp(&(&b.service, &b.name, &b.id)));
    services
}

pub(super) fn card(ui: &mut egui::Ui, project: &Project, status: Status<'_>) -> Option<Action> {
    let mut action = None;
    design::card(ui.ctx()).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(design::heading("Apps", 14.0));
        ui.add_space(8.0);
        if let Some(error) = status.error {
            ui.colored_label(design::palette(ui).red, error);
        }
        if status.phase != &Phase::Ready {
            action = preparation(ui, &status);
            return;
        }
        let Some(state) = status.session else {
            ui.label("Loading app addresses…");
            return;
        };
        if let Some(problem) = &state.problem {
            ui.label(problem);
            if ui.button("Retry addresses").clicked() {
                action = Some(Action::Refresh);
            }
            return;
        }
        let services = apps(project, state);
        if services.is_empty() {
            ui.label(
                if !project
                    .containers
                    .iter()
                    .any(|c| !c.is_job() && c.state == "running")
                {
                    "Start your project to open its apps."
                } else if state.refreshing {
                    "Discovering web apps…"
                } else {
                    "Apps appear here automatically when a web server starts listening."
                },
            );
        }
        let has_apps = !services.is_empty();
        for (container, addresses) in services {
            ui.push_id(&container.id, |ui| {
                ui.label(RichText::new(&container.service).strong());
                if project
                    .containers
                    .iter()
                    .filter(|c| !c.is_job() && c.service == container.service)
                    .count()
                    > 1
                {
                    ui.label(
                        RichText::new(&container.name)
                            .size(12.0)
                            .color(design::palette(ui).muted),
                    );
                }
                ui.add_enabled_ui(!state.refreshing, |ui| app_row(ui, addresses[0]));
                if addresses.len() > 1 {
                    ui.collapsing(format!("Other addresses ({})", addresses.len() - 1), |ui| {
                        for app in &addresses[1..] {
                            ui.add_enabled_ui(!state.refreshing, |ui| app_row(ui, app));
                        }
                    });
                }
                ui.add_space(8.0);
            });
        }
        if state.refreshing && has_apps {
            ui.label(
                RichText::new("Updating app addresses…")
                    .size(12.0)
                    .color(design::palette(ui).muted),
            );
        }
        let problems: Vec<_> = project
            .containers
            .iter()
            .filter(|c| !c.is_job() && c.state == "running")
            .filter_map(|c| {
                state
                    .snapshot
                    .unavailable
                    .get(&c.id)
                    .map(|problem| (&c.service, problem))
            })
            .collect();
        if !problems.is_empty() {
            for (service, problem) in problems {
                ui.label(format!("{service}: {problem}"));
            }
            if ui.button("Retry addresses").clicked() {
                action = Some(Action::Refresh);
            }
        }
    });
    action
}

#[cfg(test)]
mod tests {
    use super::*;
    use smol_studio::app_gateway::{AppName, discovery::Snapshot};
    use std::sync::Arc;

    pub(super) fn fixture() -> (Project, State) {
        let containers = [
            ("a", "web", "running", "False", "shop"),
            ("b", "stopped", "exited", "False", "shop"),
            ("c", "job", "running", "True", "shop"),
            ("d", "other", "running", "False", "other"),
        ];
        let project = Project {
            name: "shop".into(), source: None,
            containers: containers.iter().map(|(id, service, state, oneoff, project)| serde_json::from_value(serde_json::json!({
                "id":id.repeat(64), "name":format!("{project}-{service}-1"), "image":"alpine", "state":state, "project":project, "service":service, "one_off":oneoff,
            })).unwrap()).collect(),
        };
        let apps = project
            .containers
            .iter()
            .map(|container| App {
                name: smol_studio::app_gateway::discovery::container_address(&container.name),
                container: container.id.clone(),
                started_at: "current".into(),
                port: 8080,
            })
            .collect();
        (
            project,
            State {
                snapshot: Arc::new(Snapshot {
                    apps,
                    ..Default::default()
                }),
                ..Default::default()
            },
        )
    }

    #[test]
    fn project_apps_exclude_other_projects_jobs_stopped_and_ambiguous_generations() {
        let (project, mut state) = fixture();
        let shown = apps(&project, &state);
        assert_eq!(shown.len(), 1);
        assert_eq!(shown[0].0.service, "web");
        assert_eq!(shown[0].1.len(), 1);
        let stale = App {
            name: AppName::parse("stale.smol.localhost").unwrap(),
            started_at: "old".into(),
            ..state.snapshot.apps[0].clone()
        };
        Arc::make_mut(&mut state.snapshot).apps.push(stale);
        assert!(apps(&project, &state).is_empty());
        Arc::make_mut(&mut state.snapshot).apps.pop();
        state.refreshing = true;
        assert_eq!(
            apps(&project, &state).len(),
            1,
            "Keep published rows visible during discovery"
        );
        state.refreshing = false;
        state.problem = Some("Disconnected".into());
        assert!(apps(&project, &state).is_empty());
    }

    #[test]
    fn project_primary_address_is_stable_and_replacement_follows_current_container() {
        let (mut project, mut state) = fixture();
        let primary = state.snapshot.apps[0].url();
        let alias = App {
            name: AppName::parse("alias.smol.localhost").unwrap(),
            ..state.snapshot.apps[0].clone()
        };
        Arc::make_mut(&mut state.snapshot).apps.insert(0, alias);
        assert_eq!(apps(&project, &state)[0].1[0].url(), primary);
        project.containers[0].id = "e".repeat(64);
        assert!(apps(&project, &state).is_empty());
        for app in &mut Arc::make_mut(&mut state.snapshot).apps {
            if app.container == "a".repeat(64) {
                app.container = "e".repeat(64);
                app.started_at = "replacement".into();
            }
        }
        assert_eq!(apps(&project, &state)[0].1[0].url(), primary);
    }
    #[test]
    fn project_app_open_and_copy_are_visible_and_target_the_selected_project() {
        use crate::local_apps_ui::tests::{click, context, frame, label};
        let ctx = context();
        let (project, state) = fixture();
        let render = |ui: &mut egui::Ui| {
            card(
                ui,
                &project,
                Status {
                    phase: &Phase::Ready,
                    session: Some(&state),
                    error: None,
                    restarting: false,
                },
            );
        };
        frame(&ctx, vec![], render);
        let output = frame(&ctx, vec![], render);
        let open = label(&output, "Open app")
            .expect("Open visible at narrow width")
            .center();
        let copy = label(&output, "Copy URL")
            .expect("Copy visible at narrow width")
            .center();
        let expected = state.snapshot.apps[0].url();
        let copied = frame(&ctx, click(copy), render);
        assert!(copied.platform_output.commands.iter().any(
            |command| matches!(command, egui::OutputCommand::CopyText(value) if value == &expected)
        ));
        let opened = frame(&ctx, click(open), render);
        assert!(opened.platform_output.commands.iter().any(|command| matches!(command, egui::OutputCommand::OpenUrl(value) if value.url == expected)));
        let mut state = state;
        state.refreshing = true;
        let output = frame(&ctx, vec![], |ui| {
            card(
                ui,
                &project,
                Status {
                    phase: &Phase::Ready,
                    session: Some(&state),
                    error: None,
                    restarting: false,
                },
            );
        });
        let disabled = label(&output, "Open app")
            .expect("Keep the row visible during discovery")
            .center();
        assert!(label(&output, "Updating app addresses…").is_some());
        let clicked = frame(&ctx, click(disabled), |ui| {
            card(
                ui,
                &project,
                Status {
                    phase: &Phase::Ready,
                    session: Some(&state),
                    error: None,
                    restarting: false,
                },
            );
        });
        assert!(
            !clicked
                .platform_output
                .commands
                .iter()
                .any(|command| matches!(command, egui::OutputCommand::OpenUrl(_)))
        );
    }

    #[test]
    fn project_address_failure_offers_explicit_retry_without_automatic_prompt() {
        use crate::local_apps_ui::tests::{click, context, frame, label};
        let ctx = context();
        let (project, mut state) = fixture();
        state.problem = Some("Fixture disconnect".into());
        let mut action = None;
        let mut render = |ui: &mut egui::Ui| {
            action = card(
                ui,
                &project,
                Status {
                    phase: &Phase::Ready,
                    session: Some(&state),
                    error: None,
                    restarting: false,
                },
            );
        };
        frame(&ctx, vec![], &mut render);
        let output = frame(&ctx, vec![], &mut render);
        let retry = label(&output, "Retry addresses").unwrap().center();
        assert!(action.is_none());
        assert!(label(&output, "Open app").is_none());
        frame(&ctx, click(retry), |ui| {
            action = card(
                ui,
                &project,
                Status {
                    phase: &Phase::Ready,
                    session: Some(&state),
                    error: None,
                    restarting: false,
                },
            );
        });
        assert_eq!(action, Some(Action::Refresh));
    }
}
