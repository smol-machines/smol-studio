use super::model::{Action, Entry, Snapshot};
use eframe::egui::{self, Event, Key, Modifiers};
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, Imp, ProtocolObject, Sel};
use objc2::{DefinedClass, Encode, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSApplication, NSApplicationTerminateReply, NSEventModifierFlags, NSMenu, NSMenuDelegate,
    NSMenuItem, NSPasteboard, NSPasteboardTypeString, NSStatusBar, NSStatusItem,
    NSVariableStatusItemLength,
};
use objc2_foundation::{MainThreadMarker, NSObject, NSObjectProtocol, NSString};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::{
    cell::{Cell, RefCell},
    ffi::CString,
    rc::{Rc, Weak},
};

struct QuitGuard {
    allowed: Cell<bool>,
    attempted: Cell<bool>,
    ctx: egui::Context,
}
thread_local! {
    static QUIT_GUARD: RefCell<Option<Weak<QuitGuard>>> = const { RefCell::new(None) };
}

// AppKit calls this for native terminate: requests, including Dock/AppleEvent
// quits. Winit 0.30's delegate has no implementation, so those requests otherwise
// bypass egui's CloseRequested guard. Keep Winit's delegate and all its ivars.
unsafe extern "C-unwind" fn should_terminate(
    _delegate: &AnyObject,
    _selector: Sel,
    _app: &NSApplication,
) -> NSApplicationTerminateReply {
    QUIT_GUARD
        .try_with(|slot| {
            let Ok(slot) = slot.try_borrow() else {
                return NSApplicationTerminateReply::TerminateCancel;
            };
            let Some(guard) = slot.as_ref().and_then(Weak::upgrade) else {
                return NSApplicationTerminateReply::TerminateNow;
            };
            if guard.allowed.get() {
                NSApplicationTerminateReply::TerminateNow
            } else {
                guard.attempted.set(true);
                guard.ctx.request_repaint();
                NSApplicationTerminateReply::TerminateCancel
            }
        })
        .unwrap_or(NSApplicationTerminateReply::TerminateCancel)
}

fn install_quit_guard(app: &NSApplication, ctx: &egui::Context) -> Rc<QuitGuard> {
    let delegate = app
        .delegate()
        .expect("winit installs its application delegate before Studio");
    let object: &AnyObject = (*delegate).as_ref();
    let class = object.class();
    let selector = sel!(applicationShouldTerminate:);
    // SAFETY: Objective-C erases IMP signatures. The encoding below describes
    // exactly this callback: NSUInteger return, receiver, selector, NSApplication.
    let implementation: Imp = unsafe {
        std::mem::transmute(
            should_terminate
                as unsafe extern "C-unwind" fn(
                    &AnyObject,
                    Sel,
                    &NSApplication,
                ) -> NSApplicationTerminateReply,
        )
    };
    if let Some(method) = class.instance_method(selector) {
        assert!(
            std::ptr::fn_addr_eq(method.implementation(), implementation),
            "application delegate already handles termination; preserve its policy before installing Studio's guard"
        );
    } else {
        let encoding =
            CString::new(format!("{}@:@", NSApplicationTerminateReply::ENCODING)).unwrap();
        // SAFETY: Add only an absent method to the actual application delegate
        // class on the main thread; no method replacement, layout or isa change.
        assert!(
            unsafe {
                objc2::ffi::class_addMethod(
                    class as *const AnyClass as *mut AnyClass,
                    selector,
                    implementation,
                    encoding.as_ptr(),
                )
            }
            .as_bool()
        );
    }
    let guard = Rc::new(QuitGuard {
        allowed: Cell::new(false),
        attempted: Cell::new(false),
        ctx: ctx.clone(),
    });
    QUIT_GUARD.with(|slot| *slot.borrow_mut() = Some(Rc::downgrade(&guard)));
    guard
}

#[derive(Clone)]
enum Command {
    Show,
    ShowKey(Key),
    Workload(Action),
    Settings,
    Key(Key, bool),
    Copy,
    Cut,
    Paste,
    Close,
}
struct BridgeState {
    active: Cell<bool>,
    refresh_requested: Cell<bool>,
    commands: Vec<Command>,
    sender: SyncSender<Command>,
    ctx: egui::Context,
}

define_class!(
    // SAFETY: NSObject has no additional subclass invariants. The receiver is main-thread only.
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[ivars = BridgeState]
    struct StudioMenuTarget;
    unsafe impl NSObjectProtocol for StudioMenuTarget {}
    unsafe impl NSMenuDelegate for StudioMenuTarget {
        #[unsafe(method(menuWillOpen:))]
        fn will_open(&self, _menu: &NSMenu) {
            // AppKit forbids structural menu changes in this callback. Wake the
            // ordinary app loop; existing workers publish results asynchronously.
            self.ivars().refresh_requested.set(true);
            self.ivars().ctx.request_repaint();
        }
    }
    impl StudioMenuTarget {
        // Keep Studio's dynamic guards when AppKit auto-validates the app menu.
        #[unsafe(method(validateMenuItem:))]
        fn validate(&self, item: &NSMenuItem) -> bool { self.ivars().active.get() && item.isEnabled() }

        #[unsafe(method(studioMenuAction:))]
        fn activate(&self, item: &NSMenuItem) {
            if !self.ivars().active.get() || !item.isEnabled() { return; }
            let Some(command) = self.ivars().commands.get(item.tag() as usize).cloned() else { return; };
            if matches!(command, Command::Show | Command::Settings | Command::ShowKey(_)) || matches!(&command, Command::Workload(action) if action.verb.opens_studio()) {
                super::reveal(&self.ivars().ctx);
            }
            // Native sheets own their text editing. Try the responder chain before
            // sending editing events to egui's custom view, which has no Cocoa editor.
            let native = match command {
                Command::Copy => Some(sel!(copy:)),
                Command::Cut => Some(sel!(cut:)),
                Command::Paste => Some(sel!(paste:)),
                Command::Key(Key::A, false) => Some(sel!(selectAll:)),
                Command::Key(Key::Z, false) => Some(sel!(undo:)),
                Command::Key(Key::Z, true) => Some(sel!(redo:)),
                _ => None,
            };
            if let Some(action) = native {
                // SAFETY: These are standard one-argument responder action selectors;
                // AppKit chooses a responder implementing the selector, or returns false.
                if unsafe { NSApplication::sharedApplication(self.mtm()).sendAction_to_from(action, None, None) } {
                    return;
                }
            }
            if self.ivars().sender.try_send(command).is_ok() {
                self.ivars().ctx.request_repaint();
            }
        }
    }
);

pub(super) fn reveal() {
    let app = NSApplication::sharedApplication(
        MainThreadMarker::new().expect("Studio UI runs on the main thread"),
    );
    app.unhide(None);
    // Keep macOS 13 support; activate() was introduced in macOS 14.
    #[allow(deprecated)]
    app.activateIgnoringOtherApps(true);
}

pub struct DesktopMenu {
    pub(crate) status_item: Retained<NSStatusItem>,
    // NSMenuItem.target is weak, so retain the receiver as long as Studio is alive.
    _target: Retained<StudioMenuTarget>,
    quit_guard: Rc<QuitGuard>,
    receiver: Receiver<Command>,
    navigation: Vec<Retained<NSMenuItem>>,
    docker: Vec<Retained<NSMenuItem>>,
    close: Vec<Retained<NSMenuItem>>,
    enabled: Cell<Option<(bool, bool, bool)>>,
    virtual_machines: Retained<NSMenu>,
    containers: Retained<NSMenu>,
    contexts: Retained<NSMenu>,
    workload_target: RefCell<Option<Retained<StudioMenuTarget>>>,
    workload_snapshot: RefCell<Snapshot>,
    workload_actions: RefCell<Vec<Action>>,
}

fn item(
    mtm: MainThreadMarker,
    title: &str,
    key: &str,
    action: Option<Sel>,
) -> Retained<NSMenuItem> {
    // SAFETY: Actions below have the standard menu-action signature and target NSObject responders.
    unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            mtm.alloc(),
            &NSString::from_str(title),
            action,
            &NSString::from_str(key),
        )
    }
}
fn submenu(mtm: MainThreadMarker, bar: &NSMenu, title: &str) -> Retained<NSMenu> {
    let menu = NSMenu::new(mtm);
    menu.setTitle(&NSString::from_str(title));
    menu.setAutoenablesItems(false);
    let heading = item(mtm, title, "", None);
    heading.setSubmenu(Some(&menu));
    bar.addItem(&heading);
    menu
}

impl DesktopMenu {
    pub fn new(ctx: &egui::Context) -> Self {
        let mtm = MainThreadMarker::new().expect("Studio initializes its menu on the main thread");
        let app = NSApplication::sharedApplication(mtm);
        let quit_guard = install_quit_guard(&app, ctx);
        let bar = app
            .mainMenu()
            .expect("winit initializes the application menu before Studio");
        let app_menu = bar
            .itemAtIndex(0)
            .and_then(|i| i.submenu())
            .expect("application submenu");
        let (sender, receiver) = mpsc::sync_channel(32);
        let mut commands = Vec::new();
        let mut wired = Vec::new();
        let mut add = |menu: &NSMenu, title: &str, key: &str, command: Command| {
            let entry = item(mtm, title, key, Some(sel!(studioMenuAction:)));
            entry.setTag(commands.len() as isize);
            if matches!(command, Command::Key(_, true)) {
                entry.setKeyEquivalentModifierMask(
                    NSEventModifierFlags::Command | NSEventModifierFlags::Shift,
                );
            }
            commands.push(command);
            wired.push(entry.clone());
            menu.addItem(&entry);
            entry
        };
        // Preserve About, Services, Hide and the framework's existing app menu.
        let settings = add(&app_menu, "Settings…", ",", Command::Key(Key::Comma, false));
        app_menu.removeItem(&settings);
        app_menu.insertItem_atIndex(&settings, 1);
        app_menu.insertItem_atIndex(&NSMenuItem::separatorItem(mtm), 2);
        let edit = submenu(mtm, &bar, "Edit");
        add(&edit, "Undo", "z", Command::Key(Key::Z, false));
        add(&edit, "Redo", "z", Command::Key(Key::Z, true));
        edit.addItem(&NSMenuItem::separatorItem(mtm));
        add(&edit, "Cut", "x", Command::Cut);
        add(&edit, "Copy", "c", Command::Copy);
        add(&edit, "Paste", "v", Command::Paste);
        add(&edit, "Select All", "a", Command::Key(Key::A, false));
        edit.addItem(&NSMenuItem::separatorItem(mtm));
        let find = add(&edit, "Find…", "f", Command::Key(Key::F, false));
        let view = submenu(mtm, &bar, "View");
        let mut navigation = vec![
            settings,
            find,
            add(&view, "Go to…", "k", Command::Key(Key::K, false)),
        ];
        view.addItem(&NSMenuItem::separatorItem(mtm));
        let mut docker = Vec::new();
        for (title, key, code) in [
            ("Home", "0", Key::Num0),
            (super::model::ACTIVITY_MONITOR_TITLE, "9", Key::Num9),
            ("Virtual Machines", "1", Key::Num1),
            ("Containers", "2", Key::Num2),
            ("Images", "4", Key::Num4),
            ("Kubernetes", "8", Key::Num8),
            ("Volumes", "5", Key::Num5),
            ("Networking", "3", Key::Num3),
            ("Account", "7", Key::Num7),
        ] {
            if matches!(
                code,
                Key::Num2 | Key::Num1 | Key::Num3 | Key::Num5 | Key::Num7
            ) {
                view.addItem(&NSMenuItem::separatorItem(mtm));
            }
            let entry = add(&view, title, key, Command::Key(code, false));
            if matches!(
                code,
                Key::Num0 | Key::Num1 | Key::Num3 | Key::Num7 | Key::Num8 | Key::Num9
            ) {
                navigation.push(entry);
            } else {
                docker.push(entry);
            }
        }
        let window = submenu(mtm, &bar, "Window");
        let mut close = vec![add(&window, "Close Window", "w", Command::Close)];
        // These use AppKit's normal window responder and auto-validation.
        let minimize = item(mtm, "Minimize", "m", Some(sel!(performMiniaturize:)));
        let zoom = item(mtm, "Zoom", "", Some(sel!(performZoom:)));
        window.addItem(&minimize);
        window.addItem(&zoom);
        window.setAutoenablesItems(true);
        app.setWindowsMenu(Some(&window));
        let status_menu = NSMenu::new(mtm);
        status_menu.setTitle(&NSString::from_str("Smol Studio"));
        status_menu.setAutoenablesItems(false);
        add(&status_menu, "Open Smol Studio", "", Command::Show);
        let virtual_machines = submenu(mtm, &status_menu, super::model::VIRTUAL_MACHINES_SECTION);
        let containers = submenu(mtm, &status_menu, "Containers");
        let contexts = submenu(mtm, &status_menu, "Kubernetes terminal connection");
        navigation.push(add(
            &status_menu,
            super::model::ACTIVITY_MONITOR_TITLE,
            "",
            Command::ShowKey(Key::Num9),
        ));
        navigation.push(add(&status_menu, "Settings…", "", Command::Settings));
        status_menu.addItem(&NSMenuItem::separatorItem(mtm));
        close.push(add(&status_menu, "Quit Smol Studio", "", Command::Close));
        let status_item =
            NSStatusBar::systemStatusBar().statusItemWithLength(NSVariableStatusItemLength);
        if let Some(button) = status_item.button(mtm) {
            button.setTitle(&NSString::from_str("smol"));
            button.setToolTip(Some(&NSString::from_str("Smol Studio")));
        }
        status_item.setMenu(Some(&status_menu));
        status_item.setVisible(
            !smol_studio::preferences::Preferences::load()
                .unwrap_or_default()
                .hide_menu_bar,
        );
        // Quit must use Studio's close guard, not NSApplication.terminate, which
        // exits the event loop before an in-flight operation can finish.
        for index in 0..app_menu.numberOfItems() {
            let entry = app_menu.itemAtIndex(index).unwrap();
            // Winit titles these with the executable name, not the bundle's product name.
            for (action, title) in [
                (sel!(orderFrontStandardAboutPanel:), "About Smol Studio"),
                (sel!(hide:), "Hide Smol Studio"),
                (sel!(terminate:), "Quit Smol Studio"),
            ] {
                if entry.action() == Some(action) {
                    entry.setTitle(&NSString::from_str(title));
                }
            }
            if entry.action() == Some(sel!(terminate:)) {
                // SAFETY: The receiver below implements studioMenuAction: for NSMenuItem.
                unsafe { entry.setAction(Some(sel!(studioMenuAction:))) };
                entry.setTag(commands.len() as isize);
                commands.push(Command::Close);
                wired.push(entry.clone());
                close.push(entry);
            }
        }
        let allocated = StudioMenuTarget::alloc(mtm).set_ivars(BridgeState {
            active: Cell::new(true),
            refresh_requested: Cell::new(false),
            commands,
            sender,
            ctx: ctx.clone(),
        });
        // SAFETY: NSObject.init is the designated superclass initializer.
        let target: Retained<StudioMenuTarget> = unsafe { msg_send![super(allocated), init] };
        for entry in wired {
            // SAFETY: Retained target implements the registered action; _target keeps it alive.
            unsafe { entry.setTarget(Some(&target)) };
        }
        status_menu.setDelegate(Some(ProtocolObject::from_ref(&*target)));
        // Standard app commands retain AppKit validation; custom entries use Studio guards.
        Self {
            status_item,
            _target: target,
            quit_guard,
            receiver,
            navigation,
            docker,
            close,
            enabled: Cell::new(None),
            virtual_machines,
            containers,
            contexts,
            workload_target: RefCell::new(None),
            workload_snapshot: RefCell::new(Snapshot::default()),
            workload_actions: RefCell::new(vec![]),
        }
    }

    pub fn input(&self, raw: &mut egui::RawInput) -> bool {
        let mut close = self.quit_guard.attempted.replace(false);
        for command in self.receiver.try_iter() {
            let command = match command {
                Command::Show => continue,
                Command::Settings => Command::Key(Key::Comma, false),
                Command::ShowKey(key) => Command::Key(key, false),
                Command::Workload(action) => {
                    self.workload_actions.borrow_mut().push(action);
                    continue;
                }
                command => command,
            };
            let event = match command {
                Command::Show | Command::Settings | Command::ShowKey(_) | Command::Workload(_) => {
                    unreachable!()
                }
                Command::Key(key, shift) => Event::Key {
                    key,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Modifiers {
                        mac_cmd: true,
                        command: true,
                        shift,
                        ..Default::default()
                    },
                },
                Command::Copy => Event::Copy,
                Command::Cut => Event::Cut,
                Command::Paste => {
                    // SAFETY: AppKit's immutable, process-lifetime pasteboard type constant.
                    if let Some(text) = NSPasteboard::generalPasteboard()
                        .stringForType(unsafe { NSPasteboardTypeString })
                    {
                        raw.events.push(Event::Paste(text.to_string()));
                    }
                    continue;
                }
                Command::Close => {
                    close = true;
                    continue;
                }
            };
            raw.events.push(event.clone());
            if let Event::Key { key, modifiers, .. } = event {
                raw.events.push(Event::Key {
                    key,
                    physical_key: None,
                    pressed: false,
                    repeat: false,
                    modifiers,
                });
            }
        }
        close
    }

    pub fn take_workload_refresh(&self) -> bool {
        self._target.ivars().refresh_requested.replace(false)
    }

    pub fn take_workload_actions(&self) -> Vec<Action> {
        std::mem::take(&mut *self.workload_actions.borrow_mut())
    }

    pub fn workloads(&self, snapshot: Snapshot) {
        if self.workload_target.borrow().is_some() && *self.workload_snapshot.borrow() == snapshot {
            return;
        }
        let mtm = MainThreadMarker::new().expect("menus stay on the main thread");
        let mut commands = Vec::new();
        let mut wired = Vec::new();
        fn populate(
            mtm: MainThreadMarker,
            menu: &NSMenu,
            entries: &[Entry],
            commands: &mut Vec<Command>,
            wired: &mut Vec<Retained<NSMenuItem>>,
        ) {
            for entry in entries.iter().take(50) {
                if entry.choices.is_empty() && entry.children.is_empty() {
                    let notice = item(mtm, &entry.title, "", None);
                    notice.setEnabled(false);
                    menu.addItem(&notice);
                    continue;
                }
                let child = submenu(mtm, menu, &entry.title);
                for choice in &entry.choices {
                    let item = item(mtm, &choice.title, "", Some(sel!(studioMenuAction:)));
                    item.setTag(commands.len() as isize);
                    item.setEnabled(choice.enabled);
                    commands.push(Command::Workload(choice.action.clone()));
                    wired.push(item.clone());
                    child.addItem(&item);
                }
                populate(mtm, &child, &entry.children, commands, wired);
            }
            if entries.len() > 50 {
                let more = item(mtm, "More workloads are available in Studio", "", None);
                more.setEnabled(false);
                menu.addItem(&more);
            }
        }
        for (menu, entries, title, key) in [
            (
                &self.virtual_machines,
                &snapshot.virtual_machines,
                "Open virtual machines…",
                Key::Num1,
            ),
            (
                &self.containers,
                &snapshot.containers,
                "Open containers…",
                Key::Num2,
            ),
        ] {
            menu.removeAllItems();
            let open = item(mtm, title, "", Some(sel!(studioMenuAction:)));
            open.setTag(commands.len() as isize);
            open.setEnabled(
                self.enabled
                    .get()
                    .is_some_and(|v| v.0 && (key != Key::Num2 || v.1)),
            );
            commands.push(Command::ShowKey(key));
            wired.push(open.clone());
            menu.addItem(&open);
            menu.addItem(&NSMenuItem::separatorItem(mtm));
            if entries.is_empty() {
                let empty = item(mtm, "Open Studio to load workloads", "", None);
                empty.setEnabled(false);
                menu.addItem(&empty);
            }
            populate(mtm, menu, entries, &mut commands, &mut wired);
        }
        self.contexts.removeAllItems();
        let open = item(mtm, "Open Kubernetes…", "", Some(sel!(studioMenuAction:)));
        open.setTag(commands.len() as isize);
        open.setEnabled(self.enabled.get().is_some_and(|v| v.0));
        commands.push(Command::ShowKey(Key::Num8));
        wired.push(open.clone());
        self.contexts.addItem(&open);
        self.contexts.addItem(&NSMenuItem::separatorItem(mtm));
        if let Some(message) = &snapshot.contexts.notice {
            let notice = item(mtm, message, "", None);
            notice.setEnabled(false);
            self.contexts.addItem(&notice);
        }
        for choice in snapshot.contexts.choices.iter().take(200) {
            let entry = item(mtm, &choice.title, "", Some(sel!(studioMenuAction:)));
            entry.setTag(commands.len() as isize);
            entry.setEnabled(choice.enabled);
            entry.setState(if choice.checked { 1 } else { 0 });
            commands.push(Command::Workload(choice.action.clone()));
            wired.push(entry.clone());
            self.contexts.addItem(&entry);
        }
        if snapshot.contexts.choices.len() > 200 {
            let notice = item(
                mtm,
                "More connections in Kubernetes → Command-line tools",
                "",
                None,
            );
            notice.setEnabled(false);
            self.contexts.addItem(&notice);
        }
        let allocated = StudioMenuTarget::alloc(mtm).set_ivars(BridgeState {
            active: Cell::new(true),
            refresh_requested: Cell::new(false),
            commands,
            sender: self._target.ivars().sender.clone(),
            ctx: self._target.ivars().ctx.clone(),
        });
        // SAFETY: NSObject's designated initializer; targets outlive all their menu items.
        let target: Retained<StudioMenuTarget> = unsafe { msg_send![super(allocated), init] };
        for entry in wired {
            unsafe { entry.setTarget(Some(&target)) };
        }
        if let Some(old) = self.workload_target.borrow_mut().replace(target) {
            old.ivars().active.set(false);
        }
        *self.workload_snapshot.borrow_mut() = snapshot;
    }

    pub fn status_visible(&self) -> bool {
        self.status_item.isVisible()
    }

    pub fn set_status_visible(&self, visible: bool) {
        self.status_item.setVisible(visible);
    }

    pub fn update(&self, navigation: bool, docker: bool, close: bool) {
        if self.enabled.replace(Some((navigation, docker, close)))
            == Some((navigation, docker, close))
        {
            return;
        }
        if let Some(old) = self.workload_target.borrow_mut().take() {
            old.ivars().active.set(false);
        }
        self.quit_guard.allowed.set(close);
        for entry in &self.navigation {
            entry.setEnabled(navigation);
        }
        for entry in &self.docker {
            entry.setEnabled(navigation && docker);
        }
        for entry in &self.close {
            entry.setEnabled(close);
        }
    }
}

impl Drop for DesktopMenu {
    fn drop(&mut self) {
        NSStatusBar::systemStatusBar().removeStatusItem(&self.status_item);
    }
}
