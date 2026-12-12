// AppKit must run on the process main thread, not a Rust test worker.
#[cfg(target_os = "macos")]
#[path = "../src/desktop_menu.rs"]
mod desktop_menu;

#[cfg(target_os = "macos")]
#[path = "support/menu_tracking.rs"]
mod menu_tracking;

#[cfg(target_os = "macos")]
mod native_editor {
    use objc2::rc::Retained;
    use objc2::runtime::AnyObject;
    use objc2::{DefinedClass, MainThreadOnly, define_class, msg_send};
    use objc2_app_kit::{NSApplicationDelegate, NSResponder};
    use objc2_foundation::{MainThreadMarker, NSObject, NSObjectProtocol};
    use std::cell::Cell;

    define_class!(
        // SAFETY: Test delegate uses NSObject's layout and stays on the main thread.
        #[unsafe(super = NSObject)]
        #[thread_kind = MainThreadOnly]
        pub struct ApplicationDelegate;
        unsafe impl NSObjectProtocol for ApplicationDelegate {}
        unsafe impl NSApplicationDelegate for ApplicationDelegate {}
    );
    impl ApplicationDelegate {
        pub fn new(mtm: MainThreadMarker) -> Retained<Self> {
            // SAFETY: NSObject's designated initializer.
            unsafe { msg_send![Self::alloc(mtm), init] }
        }
    }

    define_class!(
        // SAFETY: NSResponder has no extra subclass invariants; actions stay on the main thread.
        #[unsafe(super = NSResponder)]
        #[thread_kind = MainThreadOnly]
        #[ivars = Cell<bool>]
        pub struct Editor;
        impl Editor {
            #[unsafe(method(copy:))]
            fn copy(&self, _sender: Option<&AnyObject>) { self.ivars().set(true); }
        }
    );
    impl Editor {
        pub fn new(mtm: MainThreadMarker) -> Retained<Self> {
            let this = Self::alloc(mtm).set_ivars(Cell::new(false));
            // SAFETY: NSResponder's designated initializer.
            unsafe { msg_send![super(this), init] }
        }
        pub fn copied(&self) -> bool {
            self.ivars().get()
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
fn main() {
    use eframe::egui::{self, Event, Key};
    use objc2::runtime::ProtocolObject;
    use objc2::{msg_send, sel};
    use objc2_app_kit::{
        NSApplication, NSApplicationTerminateReply, NSMenu, NSMenuDelegate, NSMenuItem,
    };
    use objc2_foundation::{MainThreadMarker, ns_string};

    if std::env::args().nth(1).as_deref() == Some("--winit-tracking-probe") {
        menu_tracking::run(
            std::env::args_os()
                .nth(2)
                .expect("isolated probe directory")
                .into(),
        );
        return;
    }
    if std::env::args().nth(1).as_deref() == Some("--winit-menu-probe") {
        winit_menu_probe(
            std::env::args()
                .nth(2)
                .expect("isolated probe directory")
                .into(),
        );
        return;
    }
    if std::env::args().nth(1).as_deref() == Some("--winit-quit-probe") {
        winit_quit_probe(
            std::env::args()
                .nth(2)
                .expect("isolated probe directory")
                .into(),
        );
        return;
    }
    let mtm = MainThreadMarker::new().expect("test runs on the main thread");
    let app = NSApplication::sharedApplication(mtm);
    let delegate = native_editor::ApplicationDelegate::new(mtm);
    app.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    // The same app-menu shape winit supplies before Studio is constructed,
    // titled with the executable name.
    let bar = NSMenu::new(mtm);
    let app_menu = NSMenu::new(mtm);
    let heading = NSMenuItem::new(mtm);
    heading.setSubmenu(Some(&app_menu));
    bar.addItem(&heading);
    // SAFETY: These are standard NSApplication actions; the test never invokes them.
    let [about, hide, quit] = [
        (
            ns_string!("About smol-studio"),
            sel!(orderFrontStandardAboutPanel:),
            ns_string!(""),
        ),
        (ns_string!("Hide smol-studio"), sel!(hide:), ns_string!("h")),
        (
            ns_string!("Quit smol-studio"),
            sel!(terminate:),
            ns_string!("q"),
        ),
    ]
    .map(|(title, action, key)| unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(mtm.alloc(), title, Some(action), key)
    });
    app_menu.addItem(&about);
    app_menu.addItem(&hide);
    app_menu.addItem(&quit);
    app.setMainMenu(Some(&bar));
    let ctx = egui::Context::default();
    let menu = desktop_menu::DesktopMenu::new(&ctx);
    let status_menu = menu.status_item.menu(mtm).expect("Studio menu-bar menu");
    let status_button = menu
        .status_item
        .button(mtm)
        .expect("Studio menu-bar button");
    assert_eq!(status_button.title().to_string(), "smol");
    assert_eq!(status_button.toolTip().unwrap().to_string(), "Smol Studio");
    assert_eq!(status_menu.numberOfItems(), 8);
    assert_eq!(
        status_menu.itemAtIndex(0).unwrap().title().to_string(),
        "Open Smol Studio"
    );
    assert_eq!(
        status_menu.itemAtIndex(5).unwrap().title().to_string(),
        "Settings…"
    );
    assert_eq!(
        status_menu.itemAtIndex(7).unwrap().title().to_string(),
        "Quit Smol Studio"
    );
    for index in [0, 3, 4, 6] {
        assert!(
            status_menu
                .itemAtIndex(index)
                .unwrap()
                .keyEquivalent()
                .is_empty()
        );
    }
    let menu_delegate = status_menu.delegate().unwrap();
    menu_delegate.menuWillOpen(&status_menu);
    menu_delegate.menuWillOpen(&status_menu);
    assert!(
        menu.take_workload_refresh(),
        "opening the menu requests one refresh"
    );
    assert!(
        !menu.take_workload_refresh(),
        "opening events coalesce without polling"
    );
    menu.set_status_visible(false);
    assert!(!menu.status_visible());
    menu.set_status_visible(true);
    assert!(menu.status_visible());
    if let Some(mode) = std::env::args().nth(1).filter(|mode| {
        matches!(
            mode.as_str(),
            "--native-quit-idle" | "--native-quit-blocked"
        )
    }) {
        let allowed = mode == "--native-quit-idle";
        assert!(allowed || mode == "--native-quit-blocked");
        menu.update(allowed, allowed, allowed);
        // SAFETY: The guard installs this exact typed application delegate method.
        let reply: NSApplicationTerminateReply =
            unsafe { msg_send![&*delegate, applicationShouldTerminate: &*app] };
        assert_eq!(
            reply,
            if allowed {
                NSApplicationTerminateReply::TerminateNow
            } else {
                NSApplicationTerminateReply::TerminateCancel
            }
        );
        if allowed {
            use std::io::Write;
            println!("Native idle quit starting");
            std::io::stdout().flush().unwrap();
        }
        app.terminate(None);
        assert!(!allowed, "idle native termination must exit");
        assert!(
            menu.input(&mut egui::RawInput::default()),
            "blocked native termination must wake Studio with feedback"
        );
        println!("Native quit was cancelled; process and menu remain usable");
        return;
    }

    assert_eq!(bar.numberOfItems(), 4);
    // The app menu names the product as the bundle and the menu-bar item do.
    for (item, title) in [
        (&about, "About Smol Studio"),
        (&hide, "Hide Smol Studio"),
        (&quit, "Quit Smol Studio"),
    ] {
        assert_eq!(item.title().to_string(), title);
    }
    let settings = app_menu.itemAtIndex(1).unwrap();
    assert_eq!(settings.title().to_string(), "Settings…");
    assert_eq!(settings.keyEquivalent().to_string(), ",");
    assert_ne!(
        quit.action(),
        Some(sel!(terminate:)),
        "Quit must not bypass the operation guard"
    );
    let edit = bar.itemAtIndex(1).unwrap().submenu().unwrap();
    let find_index = edit.numberOfItems() - 1;
    let find = edit.itemAtIndex(find_index).unwrap();
    assert_eq!(find.title().to_string(), "Find…");
    assert_eq!(find.keyEquivalent().to_string(), "f");
    let view = bar.itemAtIndex(2).unwrap().submenu().unwrap();
    let window = bar.itemAtIndex(3).unwrap().submenu().unwrap();
    assert_eq!(view.title().to_string(), "View");
    assert_eq!(window.title().to_string(), "Window");
    let view_index = |title: &str| {
        (0..view.numberOfItems())
            .find(|&index| view.itemAtIndex(index).unwrap().title().to_string() == title)
            .expect("workspace menu item")
    };
    assert_eq!(
        view.itemAtIndex(view_index("Kubernetes"))
            .unwrap()
            .keyEquivalent()
            .to_string(),
        "8"
    );
    let activity_monitor = view.itemAtIndex(view_index("Activity Monitor")).unwrap();
    assert_eq!(activity_monitor.keyEquivalent().to_string(), "9");
    assert_eq!(
        status_menu.itemAtIndex(4).unwrap().title().to_string(),
        "Activity Monitor"
    );
    let home_index = view_index("Home");

    menu.update(false, false, false);
    app_menu.update(); // AppKit's automatic validation must not re-enable guarded items.
    assert!(!settings.isEnabled());
    assert!(!find.isEnabled());
    assert!(!quit.isEnabled());
    assert!(!view.itemAtIndex(0).unwrap().isEnabled());
    assert!(!window.itemAtIndex(0).unwrap().isEnabled());
    status_menu.update();
    assert!(
        status_menu.itemAtIndex(0).unwrap().isEnabled(),
        "Studio must remain reachable while busy"
    );
    assert!(!status_menu.itemAtIndex(5).unwrap().isEnabled());
    assert!(!status_menu.itemAtIndex(7).unwrap().isEnabled());
    let mut raw = egui::RawInput::default();
    app_menu.performActionForItemAtIndex(1);
    edit.performActionForItemAtIndex(find_index);
    status_menu.performActionForItemAtIndex(5);
    status_menu.performActionForItemAtIndex(7);
    assert!(!menu.input(&mut raw));
    assert!(
        raw.events.is_empty(),
        "disabled action must never enqueue input"
    );

    menu.update(true, false, true);
    app_menu.update();
    assert!(settings.isEnabled());
    assert!(
        view.itemAtIndex(view_index("Virtual Machines"))
            .unwrap()
            .isEnabled(),
        "Machines remains available"
    );
    assert!(
        !view
            .itemAtIndex(view_index("Containers"))
            .unwrap()
            .isEnabled(),
        "busy Docker remains guarded"
    );
    assert!(quit.isEnabled());
    assert!(view.itemAtIndex(home_index).unwrap().isEnabled());
    view.performActionForItemAtIndex(home_index);
    assert!(!menu.input(&mut raw));
    assert!(matches!(raw.events.as_slice(), [
        Event::Key { key: Key::Num0, pressed: true, modifiers, .. },
        Event::Key { key: Key::Num0, pressed: false, .. },
    ] if modifiers.mac_cmd && modifiers.command));
    raw.events.clear();
    status_menu.performActionForItemAtIndex(0);
    assert!(!menu.input(&mut raw));
    assert!(
        raw.events.is_empty(),
        "opening Studio must not inject shell input"
    );
    let mut show_output = ctx.run_ui(egui::RawInput::default(), |_| {});
    let commands = &show_output.viewport_output[&egui::ViewportId::ROOT].commands;
    assert!(commands.contains(&egui::ViewportCommand::Visible(true)));
    assert!(commands.contains(&egui::ViewportCommand::Minimized(false)));
    assert!(commands.contains(&egui::ViewportCommand::Focus));
    show_output.textures_delta.clear();
    status_menu.performActionForItemAtIndex(5);
    assert!(!menu.input(&mut raw));
    assert!(matches!(raw.events.as_slice(), [
        Event::Key { key: Key::Comma, pressed: true, modifiers, .. },
        Event::Key { key: Key::Comma, pressed: false, .. },
    ] if modifiers.mac_cmd && modifiers.command));
    raw.events.clear();
    app_menu.performActionForItemAtIndex(1);
    assert!(!menu.input(&mut raw));
    assert!(matches!(raw.events.as_slice(), [
        Event::Key { key: Key::Comma, pressed: true, modifiers, .. },
        Event::Key { key: Key::Comma, pressed: false, .. },
    ] if modifiers.mac_cmd && modifiers.command));
    let mut output = ctx.run_ui(raw, |ui| {
        let ctx = ui.ctx();
        assert!(ctx.input(|i| i.key_pressed(Key::Comma)));
        assert!(
            !ctx.input(|i| i.key_down(Key::Comma)),
            "menu shortcuts must not leave held keys"
        );
    });

    output.textures_delta.clear();

    let mut raw = egui::RawInput::default();
    assert!(find.isEnabled());
    edit.performActionForItemAtIndex(find_index);
    assert!(!menu.input(&mut raw));
    assert!(matches!(raw.events.as_slice(), [
        Event::Key { key: Key::F, pressed: true, modifiers, .. },
        Event::Key { key: Key::F, pressed: false, .. },
    ] if modifiers.mac_cmd && modifiers.command));
    raw.events.clear();
    edit.performActionForItemAtIndex(4); // Copy, with no native editor responder.
    assert!(!menu.input(&mut raw));
    assert!(matches!(raw.events.as_slice(), [Event::Copy]));
    raw.events.clear();
    let native = native_editor::Editor::new(mtm);
    // SAFETY: The application and its original responder chain are live on the main thread.
    let previous = unsafe { app.nextResponder() };
    // SAFETY: Retain the native editor throughout its use in the responder chain.
    unsafe {
        app.setNextResponder(Some(&native));
    }
    edit.performActionForItemAtIndex(4);
    assert!(
        native.copied(),
        "native editors must receive their own copy action"
    );
    assert!(!menu.input(&mut raw));
    assert!(
        raw.events.is_empty(),
        "a native edit must not also reach egui"
    );
    // SAFETY: Restore the original retained responder before dropping our editor.
    unsafe {
        app.setNextResponder(previous.as_deref());
    }
    edit.performActionForItemAtIndex(1); // Redo.
    assert!(!menu.input(&mut raw));
    assert!(
        matches!(&raw.events[0], Event::Key { key: Key::Z, modifiers, .. } if modifiers.shift && modifiers.mac_cmd)
    );
    raw.events.clear();
    window.performActionForItemAtIndex(0);
    assert!(
        menu.input(&mut raw),
        "Close must enter Studio's close guard"
    );
    app_menu.performActionForItemAtIndex(app_menu.numberOfItems() - 1);
    assert!(menu.input(&mut raw), "Quit must enter the same close guard");
    status_menu.performActionForItemAtIndex(7);
    assert!(
        menu.input(&mut raw),
        "Menu-bar Quit must enter Studio's close guard"
    );
    // Exercise the real native item-to-command bridge, including identity changes.
    use desktop_menu::model::{Action, Entry, Snapshot, Target, Verb};
    let target = Target::Local(
        smol_studio::runtime::Runtime {
            executable: "/fixture/smol".into(),
            state_dir: Some("/fixture/one".into()),
        },
        "same-name".into(),
    );
    let action = Action {
        target: target.clone(),
        verb: Verb::Start,
    };
    let mut entry = Entry::new("same-name", "Local", "stopped");
    entry.add("Start", &target, Verb::Start, true);
    entry.add("Stop", &target, Verb::Stop, false);
    entry.add("Force stop…", &target, Verb::ForceStop, false);
    let snapshot = Snapshot {
        virtual_machines: vec![entry],
        containers: vec![Entry::notice("Updating containers…")],
        contexts: Default::default(),
    };
    assert!(snapshot.permits(&action));
    assert!(!snapshot.permits(&Action {
        target: target.clone(),
        verb: Verb::Stop
    }));
    menu.update(true, true, true);
    menu.workloads(snapshot.clone());
    let virtual_machines = status_menu.itemAtIndex(1).unwrap().submenu().unwrap();
    assert_eq!(virtual_machines.title().to_string(), "Virtual Machines");
    assert_eq!(
        virtual_machines.itemAtIndex(0).unwrap().title().to_string(),
        "Open virtual machines…"
    );
    let workload = virtual_machines.itemAtIndex(2).unwrap().submenu().unwrap();
    let original_item = virtual_machines.itemAtIndex(2).unwrap();
    menu.workloads(snapshot.clone());
    assert!(
        std::ptr::eq(&*original_item, &*virtual_machines.itemAtIndex(2).unwrap()),
        "unchanged state must not rebuild native menus"
    );
    workload.performActionForItemAtIndex(0);
    assert!(!menu.input(&mut raw));
    assert_eq!(menu.take_workload_actions(), vec![action.clone()]);
    workload.performActionForItemAtIndex(1);
    workload.performActionForItemAtIndex(2);
    assert!(!menu.input(&mut raw));
    assert!(
        menu.take_workload_actions().is_empty(),
        "disabled actions must not dispatch"
    );
    let mut changed = snapshot;
    if let Target::Local(runtime, _) = &mut changed.virtual_machines[0].choices[0].action.target {
        runtime.state_dir = Some("/fixture/two".into());
    }
    assert!(
        !changed.permits(&action),
        "same name in a different data root is a different workload"
    );
    menu.workloads(changed);
    workload.performActionForItemAtIndex(0);
    assert!(!menu.input(&mut raw));
    assert!(
        menu.take_workload_actions().is_empty(),
        "retained old menu must not target replacement workloads"
    );
    let fixture = tempfile::tempdir().unwrap();
    let config = fixture.path().join("config");
    std::fs::write(
        &config,
        "current-context: dev\ncontexts:\n- name: dev\n  context: {cluster: local}\n",
    )
    .unwrap();
    let source =
        smol_studio::kubeconfig::Sources::from_environment(None, config, fixture.path().into())
            .unwrap();
    let selection = source.load().unwrap().selection("dev").unwrap();
    let context_action = Action {
        target: Target::KubernetesContext(selection),
        verb: Verb::SelectContext,
    };
    let snapshot = Snapshot {
        contexts: desktop_menu::model::ContextMenu {
            notice: None,
            choices: vec![desktop_menu::model::Choice {
                title: "dev".into(),
                checked: true,
                enabled: true,
                action: context_action.clone(),
            }],
        },
        ..Default::default()
    };
    menu.workloads(snapshot.clone());
    let contexts = status_menu.itemAtIndex(3).unwrap().submenu().unwrap();
    assert_eq!(
        status_menu.itemAtIndex(3).unwrap().title().to_string(),
        "Kubernetes terminal connection"
    );
    assert_eq!(contexts.itemAtIndex(2).unwrap().state(), 1);
    contexts.performActionForItemAtIndex(2);
    menu.input(&mut raw);
    assert_eq!(menu.take_workload_actions(), vec![context_action.clone()]);
    assert!(snapshot.permits(&context_action));
    assert!(!context_action.verb.opens_studio());
    menu.workloads(Snapshot::default());
    assert!(!Snapshot::default().permits(&context_action));
    let runtime = smol_studio::runtime::Runtime {
        executable: "/fixture/smol".into(),
        state_dir: None,
    };
    for target in [
        Target::Container(runtime.clone(), "exact-container-id".into()),
        Target::Project(runtime.clone(), "project".into()),
        Target::App {
            runtime: runtime.clone(),
            container: "a".repeat(64),
            started_at: "current".into(),
            url: "https://web.smol.localhost/".into(),
        },
        Target::MachineApp {
            subject: None,
            request: smol_studio::app_routes::Request::Local {
                runtime,
                name: "machine".into(),
                pid: Some(1),
                guest: 3000,
            },
        },
        Target::Cloud {
            subject: "account-a".into(),
            tenant: Some("org-a".into()),
            id: "machine-a".into(),
        },
    ] {
        let mut entry = Entry::new("duplicate display name", "Workload", "running");
        let verbs = [
            Verb::Open,
            Verb::Resume,
            Verb::Terminal,
            Verb::Files,
            Verb::Logs,
            Verb::Copy,
            Verb::OpenApp,
            Verb::CopyApp,
        ];
        for verb in verbs {
            entry.add("Action", &target, verb, true);
        }
        let snapshot = Snapshot {
            virtual_machines: vec![entry],
            containers: vec![],
            contexts: Default::default(),
        };
        menu.workloads(snapshot.clone());
        let submenu = virtual_machines.itemAtIndex(2).unwrap().submenu().unwrap();
        for (index, verb) in verbs.into_iter().enumerate() {
            submenu.performActionForItemAtIndex(index as isize);
            menu.input(&mut raw);
            let actions = menu.take_workload_actions();
            assert_eq!(
                actions,
                vec![Action {
                    target: target.clone(),
                    verb
                }]
            );
            assert!(snapshot.permits(&actions[0]));
        }
    }
    for (mode, marker) in [
        ("--native-quit-blocked", "Native quit was cancelled"),
        ("--native-quit-idle", "Native idle quit starting"),
    ] {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .arg(mode)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{mode}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            String::from_utf8_lossy(&output.stdout).contains(marker),
            "{mode}: {}",
            String::from_utf8_lossy(&output.stdout)
        );
    }
    println!(
        "Native menu validation, navigation/edit events, guarded Close/Quit and native terminate veto/idle exit passed"
    );
}

// Explicit live-window mode for hosts with a graphical session. The ordinary
// menu tests also run on headless build hosts, so do not launch this implicitly.
#[cfg(target_os = "macos")]
fn winit_menu_probe(root: std::path::PathBuf) {
    use objc2::rc::Retained;
    use objc2_app_kit::{NSApplication, NSWindow};
    use objc2_foundation::MainThreadMarker;
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    use std::time::Duration;

    const TITLE: &str = "Smol Studio menu probe";
    assert!(root.is_dir());
    let finished = Arc::new(AtomicBool::new(false));
    let watchdog_done = finished.clone();
    let watchdog_root = root.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(30));
        if !watchdog_done.load(Ordering::Acquire) {
            let _ = std::fs::write(watchdog_root.join("timeout"), "Native menu probe timed out");
            std::process::exit(2);
        }
    });
    struct Probe {
        menu: desktop_menu::DesktopMenu,
        root: std::path::PathBuf,
        window: Option<Retained<NSWindow>>,
        phase: u8,
        checks: Vec<&'static str>,
        finished: Arc<AtomicBool>,
    }
    impl Probe {
        fn checked(&mut self, label: &'static str) {
            self.checks.push(label);
            std::fs::write(
                self.root.join("checks.json"),
                serde_json::to_vec(&self.checks).unwrap(),
            )
            .unwrap();
        }
        fn action(&self, index: isize) {
            self.menu
                .status_item
                .menu(MainThreadMarker::new().unwrap())
                .unwrap()
                .performActionForItemAtIndex(index);
        }
    }
    impl eframe::App for Probe {
        fn raw_input_hook(
            &mut self,
            ctx: &eframe::egui::Context,
            raw: &mut eframe::egui::RawInput,
        ) {
            let close = self.menu.input(raw);
            let actions = self.menu.take_workload_actions();
            if self.phase == 13 && !actions.is_empty() {
                assert_eq!(actions.len(), 1);
                assert_eq!(actions[0].verb, desktop_menu::model::Verb::Copy);
                assert!(
                    NSApplication::sharedApplication(MainThreadMarker::new().unwrap()).isHidden()
                );
                self.checked("copy action arrived without restoring the hidden window");
                self.phase = 14;
            } else if matches!(self.phase, 15 | 17) && !actions.is_empty() {
                assert_eq!(actions.len(), 1);
                assert_eq!(
                    actions[0].verb,
                    if self.phase == 15 {
                        desktop_menu::model::Verb::OpenApp
                    } else {
                        desktop_menu::model::Verb::CopyApp
                    }
                );
                assert!(
                    NSApplication::sharedApplication(MainThreadMarker::new().unwrap()).isHidden()
                );
                self.checked(if self.phase == 15 {
                    "browser action arrived without restoring Studio"
                } else {
                    "app URL copy arrived without restoring Studio"
                });
                self.phase += 1;
            } else if self.phase == 19 && !actions.is_empty() {
                assert_eq!(actions.len(), 1);
                assert_eq!(actions[0].verb, desktop_menu::model::Verb::SelectContext);
                assert!(
                    NSApplication::sharedApplication(MainThreadMarker::new().unwrap()).isHidden()
                );
                self.checked("context selection arrived without restoring Studio");
                self.phase = 20;
            } else if self.phase == 11 && !actions.is_empty() {
                assert_eq!(actions.len(), 1);
                assert_eq!(actions[0].verb, desktop_menu::model::Verb::Open);
                self.checked("native workload action reached the hidden window");
                self.phase = 12;
            } else {
                assert!(actions.is_empty());
            }
            if self.phase == 5
                && raw.events.iter().any(|e| {
                    matches!(
                        e,
                        eframe::egui::Event::Key {
                            key: eframe::egui::Key::Comma,
                            pressed: true,
                            ..
                        }
                    )
                })
            {
                self.checked("settings shortcut received by native window");
                self.phase = 6;
            }
            if close && self.phase == 7 {
                self.checked("native quit veto preserved the window");
                self.phase = 8;
            } else if close && self.phase == 9 {
                self.checked("menu quit entered the window close path");
                self.finished.store(true, Ordering::Release);
                ctx.send_viewport_cmd(eframe::egui::ViewportCommand::Close);
            } else {
                assert!(!close, "unexpected close request in phase {}", self.phase);
            }
        }
        fn logic(&mut self, ctx: &eframe::egui::Context, _frame: &mut eframe::Frame) {
            let app = NSApplication::sharedApplication(MainThreadMarker::new().unwrap());
            if self.window.is_none() {
                self.window = app
                    .windows()
                    .to_vec()
                    .into_iter()
                    .find(|w| w.title().to_string() == TITLE);
            }
            if let Some(window) = self.window.clone() {
                match self.phase {
                    0 if window.isVisible() => {
                        self.checked("native window appeared");
                        self.menu.update(true, true, false);
                        app.hide(None);
                        self.phase = 1;
                    }
                    1 if app.isHidden() => {
                        self.checked("application hidden");
                        self.action(0);
                        self.phase = 2;
                    }
                    2 if !app.isHidden() && window.isVisible() => {
                        self.checked("menu restored hidden window");
                        window.miniaturize(None);
                        self.phase = 3;
                    }
                    3 if window.isMiniaturized() => {
                        self.checked("native window minimized");
                        self.action(0);
                        self.phase = 4;
                    }
                    4 if !window.isMiniaturized() && window.isVisible() => {
                        self.checked("menu restored minimized window");
                        self.action(5);
                        self.phase = 5;
                    }
                    6 => {
                        app.hide(None);
                        self.phase = 10;
                    }
                    10 if app.isHidden() => {
                        use desktop_menu::model::{Entry, Snapshot, Target, Verb};
                        let target = Target::Local(
                            smol_studio::runtime::Runtime {
                                executable: "/fixture/smol".into(),
                                state_dir: None,
                            },
                            "native-probe".into(),
                        );
                        let mut entry = Entry::new("native-probe", "Local", "stopped");
                        entry.add("Open in Studio", &target, Verb::Open, true);
                        entry.add("Copy name", &target, Verb::Copy, true);
                        let app_target = Target::App {
                            runtime: smol_studio::runtime::Runtime {
                                executable: "/fixture/smol".into(),
                                state_dir: None,
                            },
                            container: "a".repeat(64),
                            started_at: "current".into(),
                            url: "https://web.smol.localhost/".into(),
                        };
                        entry.add("Open app", &app_target, Verb::OpenApp, true);
                        entry.add("Copy app URL", &app_target, Verb::CopyApp, true);
                        let config = self.root.join("kubeconfig");
                        std::fs::write(&config, "current-context: old\ncontexts:\n- name: new\n  context: {cluster: local}\n").unwrap();
                        let selection = smol_studio::kubeconfig::Sources::from_environment(
                            None,
                            config,
                            self.root.clone(),
                        )
                        .unwrap()
                        .load()
                        .unwrap()
                        .selection("new")
                        .unwrap();
                        self.menu.workloads(Snapshot {
                            virtual_machines: vec![entry],
                            containers: vec![],
                            contexts: desktop_menu::model::ContextMenu {
                                notice: None,
                                choices: vec![desktop_menu::model::Choice {
                                    title: "new".into(),
                                    enabled: true,
                                    checked: false,
                                    action: desktop_menu::model::Action {
                                        target: Target::KubernetesContext(selection),
                                        verb: Verb::SelectContext,
                                    },
                                }],
                            },
                        });
                        let menu = self
                            .menu
                            .status_item
                            .menu(MainThreadMarker::new().unwrap())
                            .unwrap();
                        menu.itemAtIndex(1)
                            .unwrap()
                            .submenu()
                            .unwrap()
                            .itemAtIndex(2)
                            .unwrap()
                            .submenu()
                            .unwrap()
                            .performActionForItemAtIndex(1);
                        self.phase = 13;
                    }
                    phase @ (14 | 16) => {
                        let menu = self
                            .menu
                            .status_item
                            .menu(MainThreadMarker::new().unwrap())
                            .unwrap();
                        menu.itemAtIndex(1)
                            .unwrap()
                            .submenu()
                            .unwrap()
                            .itemAtIndex(2)
                            .unwrap()
                            .submenu()
                            .unwrap()
                            .performActionForItemAtIndex(if phase == 14 { 2 } else { 3 });
                        self.phase = phase + 1;
                    }
                    18 => {
                        self.menu
                            .status_item
                            .menu(MainThreadMarker::new().unwrap())
                            .unwrap()
                            .itemAtIndex(3)
                            .unwrap()
                            .submenu()
                            .unwrap()
                            .performActionForItemAtIndex(2);
                        self.phase = 19;
                    }
                    20 => {
                        let menu = self
                            .menu
                            .status_item
                            .menu(MainThreadMarker::new().unwrap())
                            .unwrap();
                        menu.itemAtIndex(1)
                            .unwrap()
                            .submenu()
                            .unwrap()
                            .itemAtIndex(2)
                            .unwrap()
                            .submenu()
                            .unwrap()
                            .performActionForItemAtIndex(0);
                        self.phase = 11;
                    }
                    12 if !app.isHidden() && window.isVisible() => {
                        self.checked("native workload action restored the window");
                        self.phase = 7;
                        app.terminate(None);
                    }
                    8 => {
                        assert!(window.isVisible());
                        self.menu.update(true, true, true);
                        self.phase = 9;
                        self.action(7);
                    }
                    _ => {}
                }
            }
            if !matches!(self.phase, 13 | 15 | 17 | 19) {
                ctx.request_repaint_after(Duration::from_millis(50));
            }
        }
        fn ui(&mut self, ui: &mut eframe::egui::Ui, _frame: &mut eframe::Frame) {
            ui.label("Checking native menu, window recovery and guarded quit.");
        }
    }
    let probe_finished = finished.clone();
    eframe::run_native(
        TITLE,
        eframe::NativeOptions {
            viewport: eframe::egui::ViewportBuilder::default()
                .with_title(TITLE)
                .with_inner_size([640.0, 360.0]),
            ..Default::default()
        },
        Box::new(move |cc| {
            Ok(Box::new(Probe {
                menu: desktop_menu::DesktopMenu::new(&cc.egui_ctx),
                root,
                window: None,
                phase: 0,
                checks: Vec::new(),
                finished: probe_finished.clone(),
            }))
        }),
    )
    .unwrap();
    assert!(
        finished.load(Ordering::Acquire),
        "window closed before the menu checks finished"
    );
}

// Opt-in live probe for AppleEvent quit requests against the actual winit delegate.
// The controlling test owns the directory and removes `hold` when work is done.
#[cfg(target_os = "macos")]
fn winit_quit_probe(root: std::path::PathBuf) {
    struct Probe {
        menu: desktop_menu::DesktopMenu,
        root: std::path::PathBuf,
    }
    impl eframe::App for Probe {
        fn raw_input_hook(
            &mut self,
            _ctx: &eframe::egui::Context,
            raw: &mut eframe::egui::RawInput,
        ) {
            if self.menu.input(raw) {
                std::fs::write(self.root.join("attempted"), "blocked native quit received")
                    .unwrap();
            }
        }
        fn ui(&mut self, ui: &mut eframe::egui::Ui, _frame: &mut eframe::Frame) {
            let held = self.root.join("hold").exists();
            self.menu.update(true, true, !held);
            std::fs::write(self.root.join("state"), if held { "busy" } else { "idle" }).unwrap();
            ui.label(if held {
                "Operation active"
            } else {
                "Ready to quit"
            });
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(50));
        }
    }
    eframe::run_native(
        "Smol Studio quit probe",
        eframe::NativeOptions::default(),
        Box::new(move |cc| {
            Ok(Box::new(Probe {
                menu: desktop_menu::DesktopMenu::new(&cc.egui_ctx),
                root,
            }))
        }),
    )
    .unwrap();
}
