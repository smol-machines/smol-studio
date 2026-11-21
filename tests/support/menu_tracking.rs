//! Opt-in live menu tracking check; the normal native test remains headless-safe.
use super::desktop_menu::{
    DesktopMenu,
    model::{Entry, Snapshot, Target, Verb},
};
use eframe::egui;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{DefinedClass, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::NSMenu;
use objc2_foundation::{MainThreadMarker, NSArray, NSObject, NSObjectProtocol, NSPoint, NSString};
use std::{
    cell::Cell,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
struct State {
    menu: Retained<NSMenu>,
    ctx: egui::Context,
    tracking: Cell<bool>,
    returned: Cell<bool>,
}
define_class!(
    // SAFETY: NSObject has no additional invariants; callbacks stay on the main thread.
    #[unsafe(super = NSObject)] #[thread_kind = MainThreadOnly] #[ivars = State]
    struct Driver;
    unsafe impl NSObjectProtocol for Driver {}
    impl Driver {
        #[unsafe(method(openProbe:))]
        fn open(&self, _arg: Option<&AnyObject>) {
            self.ivars().tracking.set(true);
            self.ivars().menu.popUpMenuPositioningItem_atLocation_inView(None, NSPoint::new(150.0,150.0),None);
            self.ivars().tracking.set(false);
            self.ivars().returned.set(true);
            self.ivars().ctx.request_repaint();
        }
        #[unsafe(method(cancelProbe:))]
        fn cancel(&self, _arg: Option<&AnyObject>) { self.ivars().menu.cancelTracking(); }
    }
);
struct Probe {
    menu: DesktopMenu,
    driver: Retained<Driver>,
    scheduled: bool,
    requests: usize,
    fresh: Arc<AtomicBool>,
    handled: bool,
    start: Instant,
    root: PathBuf,
}
impl eframe::App for Probe {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let d = self.driver.ivars();
        if !self.scheduled {
            self.scheduled = true;
            let modes = NSArray::from_slice(&[&*NSString::from_str("kCFRunLoopCommonModes")]);
            // SAFETY: The retained main-thread receiver implements these exact one-object selectors.
            unsafe {
                let _: () = msg_send![&*self.driver, performSelector:sel!(openProbe:), withObject:None::<&AnyObject>, afterDelay:0.2f64];
                let _: () = msg_send![&*self.driver, performSelector:sel!(cancelProbe:), withObject:None::<&AnyObject>, afterDelay:2.0f64, inModes:&*modes];
            }
        }
        if self.menu.take_workload_refresh() {
            self.requests += 1;
            assert!(
                d.tracking.get(),
                "the opening callback must reach the app before tracking finishes"
            );
            let fresh = self.fresh.clone();
            let wake = ctx.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(100));
                fresh.store(true, Ordering::Release);
                wake.request_repaint();
            });
        }
        if self.fresh.load(Ordering::Acquire) && d.tracking.get() && !self.handled {
            self.handled = true;
            let mut entry = Entry::new("fresh-vm", "Local", "running");
            entry.add(
                "Open in Studio",
                &Target::Local(
                    smol_studio::runtime::Runtime {
                        executable: "/fixture/smol".into(),
                        state_dir: None,
                    },
                    "fresh-vm".into(),
                ),
                Verb::Open,
                true,
            );
            self.menu.workloads(Snapshot {
                virtual_machines: vec![entry],
                containers: vec![],
            });
            let virtual_machines = d.menu.itemAtIndex(1).unwrap().submenu().unwrap();
            assert!(
                virtual_machines
                    .itemAtIndex(2)
                    .unwrap()
                    .title()
                    .to_string()
                    .starts_with("fresh-vm")
            );
            d.menu.cancelTracking();
        }
        if d.returned.get() {
            std::fs::write(self.root.join("result.json"),serde_json::json!({"refresh_requests":self.requests,"async_result_during_tracking":self.handled,"seconds":self.start.elapsed().as_secs_f64()}).to_string()).unwrap();
            assert_eq!(self.requests, 1);
            assert!(self.handled, "result arrived only after the menu closed");
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }
    fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
        ui.label("Owned menu tracking probe");
    }
}
pub fn run(root: PathBuf) {
    std::fs::create_dir_all(&root).unwrap();
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_secs(15));
        std::process::exit(4);
    });
    eframe::run_native(
        "Smol menu tracking probe",
        eframe::NativeOptions::default(),
        Box::new(move |cc| {
            let mtm = MainThreadMarker::new().unwrap();
            let menu = DesktopMenu::new(&cc.egui_ctx);
            menu.update(true, true, true);
            menu.workloads(Snapshot::default());
            let allocated = Driver::alloc(mtm).set_ivars(State {
                menu: menu.status_item.menu(mtm).unwrap(),
                ctx: cc.egui_ctx.clone(),
                tracking: Cell::new(false),
                returned: Cell::new(false),
            });
            // SAFETY: NSObject's designated initializer.
            let driver: Retained<Driver> = unsafe { msg_send![super(allocated), init] };
            Ok(Box::new(Probe {
                menu,
                driver,
                scheduled: false,
                requests: 0,
                fresh: Arc::new(AtomicBool::new(false)),
                handled: false,
                start: Instant::now(),
                root,
            }))
        }),
    )
    .unwrap();
}
