use crate::design;
use eframe::egui::{self, Color32, FontId};
use smol_studio::{runtime::Runtime, terminal::Terminal};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

const MAX_SESSIONS: usize = 8;

fn output_wake(ctx: &egui::Context, visible: Arc<AtomicBool>) -> impl Fn() + Send + Sync + 'static {
    let ctx = ctx.clone();
    move || {
        if visible.load(Ordering::Relaxed) {
            ctx.request_repaint_after(std::time::Duration::from_millis(16));
        }
        // Hidden sessions still parse and retain output. Showing the window or
        // selecting the tab supplies the repaint that displays the latest data.
    }
}

#[derive(Clone)]
enum Source {
    Machine(Runtime, String),
    Container(String, String),
}
struct Session {
    id: u64,
    source: Source,
    view: TerminalWindow,
}

/// One workspace owns every shell, independently of the selected resource.
#[derive(Default)]
pub struct Terminals {
    sessions: Vec<Session>,
    selected: usize,
    next_id: u64,
    open: bool,
    error: Option<String>,
}
impl Terminals {
    pub fn open_machine(
        &mut self,
        ctx: &egui::Context,
        runtime: Runtime,
        name: String,
    ) -> Result<(), String> {
        self.add(ctx, Source::Machine(runtime, name))
    }
    fn machine_index(&self, runtime: &Runtime, name: &str) -> Option<usize> {
        self.sessions.iter().position(|session| matches!(
            &session.source, Source::Machine(owner, machine) if owner == runtime && machine == name
        ))
    }

    pub fn open_inline(
        &mut self,
        ctx: &egui::Context,
        runtime: &Runtime,
        name: &str,
    ) -> Result<(), String> {
        if let Some(index) = self.machine_index(runtime, name) {
            self.selected = index;
            if !self.sessions[index]
                .view
                .terminal
                .state
                .lock()
                .unwrap()
                .exited
            {
                self.sessions[index].view.focus_next = true;
                return Ok(());
            }
            self.end_selected();
        }
        self.open_machine(ctx, runtime.clone(), name.to_owned())
    }

    pub fn inline_visibility(&self, runtime: &Runtime, name: Option<&str>) {
        let index = name.and_then(|name| self.machine_index(runtime, name));
        for (i, session) in self.sessions.iter().enumerate() {
            session
                .view
                .visible
                .store(Some(i) == index, Ordering::Relaxed);
        }
    }

    pub fn inline_contents(&mut self, ui: &mut egui::Ui, runtime: &Runtime, name: &str) -> bool {
        let Some(index) = self.machine_index(runtime, name) else {
            return false;
        };
        self.selected = index;
        if ui
            .button("End shell")
            .on_hover_text("Close this shell and return to the command box.")
            .clicked()
        {
            self.end_selected();
            return false;
        }
        let session = &mut self.sessions[index];
        ui.push_id(("machine-console", session.id), |ui| {
            session.view.contents(ui)
        });
        true
    }

    fn container_index(&self, id: &str) -> Option<usize> {
        self.sessions.iter().position(
            |session| matches!(&session.source, Source::Container(container, _) if container == id),
        )
    }

    /// Open a container's shell for its Terminal tab, or return to the one
    /// already open there. A shell that has exited is replaced.
    pub fn open_inline_container(
        &mut self,
        ctx: &egui::Context,
        id: &str,
        name: &str,
    ) -> Result<(), String> {
        if let Some(index) = self.container_index(id) {
            self.selected = index;
            if !self.sessions[index]
                .view
                .terminal
                .state
                .lock()
                .unwrap()
                .exited
            {
                self.sessions[index].view.focus_next = true;
                return Ok(());
            }
            self.end_selected();
        }
        self.add(ctx, Source::Container(id.to_owned(), name.to_owned()))
    }

    /// Only the shell of the container whose Terminal tab is on screen repaints.
    pub fn inline_container_visibility(&self, id: Option<&str>) {
        let index = id.and_then(|id| self.container_index(id));
        for (i, session) in self.sessions.iter().enumerate() {
            session
                .view
                .visible
                .store(Some(i) == index, Ordering::Relaxed);
        }
    }

    /// Draw a container's shell in place. False when it has none open.
    pub fn inline_container_contents(&mut self, ui: &mut egui::Ui, id: &str) -> bool {
        let Some(index) = self.container_index(id) else {
            return false;
        };
        self.selected = index;
        if ui
            .button("End shell")
            .on_hover_text("Close this shell. The container keeps running.")
            .clicked()
        {
            self.end_selected();
            return false;
        }
        let session = &mut self.sessions[index];
        ui.push_id(("container-console", session.id), |ui| {
            session.view.contents(ui)
        });
        true
    }
    fn add(&mut self, ctx: &egui::Context, source: Source) -> Result<(), String> {
        self.open = true;
        if self.sessions.len() >= MAX_SESSIONS {
            return Err(
                "Eight terminal sessions are open. End a session before opening another.".into(),
            );
        }
        let view = match &source {
            Source::Machine(runtime, name) => {
                TerminalWindow::new(ctx, runtime.clone(), name.clone())
            }
            Source::Container(id, name) => TerminalWindow::for_container(ctx, id, name)?,
        };
        self.next_id += 1;
        self.sessions.push(Session {
            id: self.next_id,
            source,
            view,
        });
        self.selected = self.sessions.len() - 1;
        self.error = None;
        self.update_visibility(ctx.input(|i| i.viewport().visible() != Some(false)));
        ctx.request_repaint();
        Ok(())
    }
    fn end_selected(&mut self) {
        self.sessions.remove(self.selected);
        self.selected = self.selected.min(self.sessions.len().saturating_sub(1));
        self.error = None;
        if let Some(session) = self.sessions.get_mut(self.selected) {
            session.view.focus_next = true;
        } else {
            self.open = false;
        }
    }
    pub fn show_error(&mut self, error: String) {
        self.open = true;
        self.error = Some(error);
    }
    pub fn focused(&self, ctx: &egui::Context) -> bool {
        self.open
            && self
                .sessions
                .get(self.selected)
                .is_some_and(|session| session.view.focused(ctx))
    }
    pub fn status_button(&mut self, ui: &mut egui::Ui) {
        if !self.sessions.is_empty()
            && ui
                .button(format!("Terminals ({})", self.sessions.len()))
                .on_hover_text("Show open shells; hiding the window keeps sessions running.")
                .clicked()
        {
            self.open = true;
            self.sessions[self.selected].view.focus_next = true;
            self.update_visibility(ui.ctx().input(|i| i.viewport().visible() != Some(false)));
            ui.ctx().request_repaint();
        }
    }

    // This also runs from App::logic: an occluded window may receive logic
    // updates without drawing, but its PTY readers must still stop repainting.
    pub fn update_visibility(&self, app_visible: bool) {
        for (index, session) in self.sessions.iter().enumerate() {
            session.view.visible.store(
                app_visible && self.open && self.selected == index,
                Ordering::Relaxed,
            );
        }
    }

    pub fn ui(&mut self, ctx: &egui::Context, enabled: bool) {
        self.update_visibility(ctx.input(|i| i.viewport().visible() != Some(false)));
        if !self.open {
            return;
        }
        let mut open = self.open;
        let mut duplicate = None;
        let mut end = false;
        let size =
            (ctx.content_rect().size() - egui::vec2(48.0, 80.0)).min(egui::vec2(900.0, 540.0));
        egui::Window::new("Terminals")
            .id(egui::Id::unique("terminal-workspace"))
            .open(&mut open)
            .default_size(size)
            .default_pos(ctx.content_rect().center() - size / 2.0)
            .min_size([420.0, 240.0])
            .collapsible(false)
            .show(ctx, |ui| {
                if !enabled { design::disable_dialog_background(ui); }
                egui::ScrollArea::horizontal().id_salt("terminal-tabs").auto_shrink([false, true]).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        for (index, session) in self.sessions.iter_mut().enumerate() {
                            let label = format!("{} · {}", session.id, session.view.name);
                            let response = ui.add_sized([180.0, crate::design::BUTTON_HEIGHT], egui::Button::new(&label).selected(self.selected == index).truncate()).on_hover_text(&label);
                            if response.clicked() {
                                self.selected = index;
                                session.view.focus_next = true;
                            }
                            if session.view.focus_next { response.scroll_to_me(Some(egui::Align::Center)); }
                        }
                    });
                });
                ui.add_space(8.0);
                ui.horizontal_wrapped(|ui| {
                    if ui.add_enabled(self.sessions.len() < MAX_SESSIONS && !self.sessions.is_empty(), egui::Button::new("+ New shell")).on_hover_text("Open another shell on the selected machine or container.").on_disabled_hover_text("End a session before opening another; up to eight can stay open.").clicked() {
                        duplicate = self.sessions.get(self.selected).map(|s| s.source.clone());
                    }
                    if ui.add_enabled(!self.sessions.is_empty(), egui::Button::new("End session")).on_hover_text("Close this shell and its commands. The machine or container keeps running.").clicked() { end = true; }
                    ui.label(egui::RichText::new("Hiding this window keeps sessions running.").size(11.0).color(design::palette(ui).muted));
                });
                ui.add_space(8.0);
                if let Some(error) = &self.error {
                    design::error_notice(ui, "Terminal could not be opened", error);
                }
                if let Some(session) = self.sessions.get_mut(self.selected) {
                    ui.push_id(session.id, |ui| session.view.contents(ui));
                }
            });
        self.open = open;
        if end {
            self.end_selected();
        }
        if let Some(source) = duplicate
            && let Err(error) = self.add(ctx, source)
        {
            self.show_error(error);
        }
        // Tab selection and closing the terminal window take effect during
        // this draw; do not leave the previous reader repainting until later.
        self.update_visibility(ctx.input(|i| i.viewport().visible() != Some(false)));
    }
}

pub struct TerminalWindow {
    terminal: Terminal,
    name: String,
    focus_next: bool,
    visible: Arc<AtomicBool>,
    size: (u16, u16),
    error: Option<String>,
    focus_id: Option<egui::Id>,
    selection: Option<Selection>,
    revision: u64,
    scroll_pixels: f32,
}
impl TerminalWindow {
    pub fn new(ctx: &egui::Context, runtime: Runtime, name: String) -> Self {
        let visible = Arc::new(AtomicBool::new(false));
        Self {
            terminal: Terminal::start(runtime, name.clone(), output_wake(ctx, visible.clone())),
            name,
            focus_next: true,
            visible,
            size: (24, 80),
            error: None,
            focus_id: None,
            selection: None,
            revision: 0,
            scroll_pixels: 0.0,
        }
    }
    pub fn for_container(ctx: &egui::Context, id: &str, name: &str) -> Result<Self, String> {
        let visible = Arc::new(AtomicBool::new(false));
        Ok(Self {
            terminal: Terminal::container(id, output_wake(ctx, visible.clone()))?,
            name: format!("{name} · container"),
            focus_next: true,
            visible,
            size: (24, 80),
            error: None,
            focus_id: None,
            selection: None,
            revision: 0,
            scroll_pixels: 0.0,
        })
    }
    pub fn focused(&self, ctx: &egui::Context) -> bool {
        self.focus_id
            .is_some_and(|id| ctx.memory(|m| m.has_focus(id)))
    }
    fn contents(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        let mut state = self.terminal.state.lock().unwrap();
        if self.revision != state.revision {
            self.revision = state.revision;
            self.selection = None;
        }
        let mut controls_focus = None;
        ui.horizontal(|ui| {
            ui.label(design::caption(ui, &state.status));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let screen = state.parser.screen();
                let offset = screen.scrollback();
                if ui
                    .add_enabled(offset > 0, egui::Button::new("Latest"))
                    .clicked()
                {
                    state.parser.screen_mut().set_scrollback(0);
                    self.selection = None;
                }
                let copy = ui.add(design::copy_button(if self.selection.is_some() {
                    "Copy selection"
                } else {
                    "Copy screen"
                }));
                controls_focus = Some(copy.id);
                if copy.clicked() {
                    ctx.copy_text(copy_text(state.parser.screen(), self.selection));
                }
                if offset > 0 {
                    ui.label(design::caption(ui, format!("{offset} lines back")));
                }
            });
        });
        ui.label(
            egui::RichText::new("Drag to select · scroll for history · Shift+Page Up / Down · Shift+Esc for controls")
                .size(11.0)
                .color(design::palette(ui).muted),
        );
        ui.add_space(6.0);
        if let Some(error) = &self.error {
            ui.colored_label(design::palette(ui).red, error);
        }
        let font = FontId::monospace(14.0);
        let cell = egui::vec2(ui.fonts_mut(|f| f.glyph_width(&font, 'M')), 18.0);
        // The dark field keeps the text 8 points off its edges, as the machine console does.
        let inset = 8.0;
        let cols = (((ui.available_width() - 2.0 * inset) / cell.x) as u16).clamp(10, 240);
        let rows = (((ui.available_height() - 2.0 * inset) / cell.y) as u16).clamp(2, 100);
        if self.size != (rows, cols) && self.terminal.resize(rows, cols) {
            self.size = (rows, cols);
            self.selection = None;
        }
        let (field, response) = ui.allocate_exact_size(
            egui::vec2(cols as f32 * cell.x, rows as f32 * cell.y) + egui::Vec2::splat(2.0 * inset),
            egui::Sense::click_and_drag(),
        );
        let rect = field.shrink(inset);
        self.focus_id = Some(response.id);
        if self.focus_next && ui.is_enabled() {
            response.request_focus();
            self.focus_next = false;
        }
        if response.clicked() {
            response.request_focus();
            self.selection = None;
        }
        if response.hovered() && !state.parser.screen().alternate_screen() {
            let delta = ui.input_mut(|i| std::mem::take(&mut i.smooth_scroll_delta.y));
            self.scroll_pixels += delta;
            let lines = (self.scroll_pixels / cell.y).trunc() as i32;
            if lines != 0 {
                self.scroll_pixels -= lines as f32 * cell.y;
                scroll(state.parser.screen_mut(), lines);
                self.selection = None;
            }
        }
        if response.drag_started()
            && let Some(origin) = ctx.input(|i| i.pointer.press_origin())
        {
            response.request_focus();
            let anchor = cell_at(origin, rect, cell, rows, cols);
            self.selection = Some(Selection {
                anchor,
                focus: anchor,
            });
        }
        if response.dragged()
            && let Some(pos) = response.interact_pointer_pos()
            && let Some(selection) = &mut self.selection
        {
            selection.focus = cell_at(pos, rect, cell, rows, cols);
        }
        ui.memory_mut(|memory| {
            memory.set_focus_lock_filter(
                response.id,
                egui::EventFilter {
                    tab: true,
                    horizontal_arrows: true,
                    vertical_arrows: true,
                    escape: true,
                },
            )
        });
        let painter = ui.painter_at(field);
        painter.rect_filled(field, 0, Color32::from_rgb(24, 27, 34));
        let screen = state.parser.screen();
        response.widget_info(|| {
            let mut info = egui::WidgetInfo::labeled(
                egui::Role::Terminal,
                ui.is_enabled(),
                format!("{} terminal, {}", self.name, state.status),
            );
            // This closure only runs when accessibility or a widget event needs
            // the value; ordinary rendering does not allocate another screen.
            info.current_text_value = Some(screen.contents());
            info
        });
        ctx.accesskit_node_builder(response.id, |node| {
            node.set_description("Press Shift+Escape to move to the terminal controls.");
        });
        let selected = self.selection.map(|s| s.bounds(screen));
        for row in 0..rows {
            for col in 0..cols {
                let Some(c) = screen.cell(row, col) else {
                    continue;
                };
                if c.is_wide_continuation() {
                    continue;
                }
                let pos = rect.min + egui::vec2(col as f32 * cell.x, row as f32 * cell.y);
                let mut fg = color(c.fgcolor(), Color32::from_rgb(225, 228, 234));
                let mut bg = color(c.bgcolor(), Color32::from_rgb(24, 27, 34));
                if c.inverse() {
                    std::mem::swap(&mut fg, &mut bg);
                }
                painter.rect_filled(
                    egui::Rect::from_min_size(
                        pos,
                        egui::vec2(cell.x * if c.is_wide() { 2.0 } else { 1.0 }, cell.y),
                    ),
                    0,
                    bg,
                );
                if selected.is_some_and(|(start, end)| (row, col) >= start && (row, col) < end) {
                    painter.rect_filled(
                        egui::Rect::from_min_size(
                            pos,
                            egui::vec2(cell.x * if c.is_wide() { 2.0 } else { 1.0 }, cell.y),
                        ),
                        0,
                        Color32::from_rgba_unmultiplied(125, 161, 220, 100),
                    );
                }
                painter.text(pos, egui::Align2::LEFT_TOP, c.contents(), font.clone(), fg);
            }
        }
        if response.has_focus()
            && !state.exited
            && !screen.hide_cursor()
            && screen.scrollback() == 0
        {
            let (row, col) = screen.cursor_position();
            let pos =
                rect.min + egui::vec2(col as f32 * cell.x, row as f32 * cell.y + cell.y - 2.0);
            painter.rect_filled(
                egui::Rect::from_min_size(pos, egui::vec2(cell.x, 2.0)),
                0,
                Color32::WHITE,
            );
        }
        let application_cursor = screen.application_cursor();
        let paste_mode = screen.bracketed_paste();
        let exited = state.exited;
        drop(state);
        if response.has_focus()
            && ui.is_enabled()
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::SHIFT, egui::Key::Escape))
            && let Some(controls) = controls_focus
        {
            ctx.memory_mut(|memory| memory.request_focus(controls));
        }
        if response.has_focus() && ui.is_enabled() {
            for event in ctx.input(|i| i.events.clone()) {
                if let egui::Event::Key {
                    key,
                    modifiers,
                    pressed: true,
                    ..
                } = &event
                {
                    // A navigation key that enters the terminal belongs to
                    // desktop focus traversal, not to the guest shell.
                    if response.gained_focus()
                        && matches!(
                            key,
                            egui::Key::Tab
                                | egui::Key::ArrowUp
                                | egui::Key::ArrowDown
                                | egui::Key::ArrowLeft
                                | egui::Key::ArrowRight
                        )
                    {
                        continue;
                    }
                    if !cfg!(target_os = "macos")
                        && modifiers.ctrl
                        && modifiers.shift
                        && *key == egui::Key::C
                    {
                        ctx.copy_text(copy_text(
                            self.terminal.state.lock().unwrap().parser.screen(),
                            self.selection,
                        ));
                        continue;
                    }
                    if let Some(lines) = history_key(*key, *modifiers, rows) {
                        let mut state = self.terminal.state.lock().unwrap();
                        if !state.parser.screen().alternate_screen() {
                            scroll(state.parser.screen_mut(), lines);
                            self.selection = None;
                            ctx.request_repaint();
                            continue;
                        }
                    }
                }
                let bytes = match event {
                    // egui turns Ctrl-C/Ctrl-X into clipboard events before
                    // widgets see key presses; a focused terminal needs the bytes.
                    egui::Event::Copy
                        if cfg!(target_os = "macos") || ctx.input(|i| i.modifiers.shift) =>
                    {
                        ctx.copy_text(copy_text(
                            self.terminal.state.lock().unwrap().parser.screen(),
                            self.selection,
                        ));
                        None
                    }
                    _ if exited => None,
                    egui::Event::Copy => Some(vec![3]),
                    // Command-X is a desktop edit action; terminal output is
                    // not editable. A real Control-X arrives as a key event.
                    egui::Event::Cut if cfg!(target_os = "macos") => None,
                    egui::Event::Cut => Some(vec![24]),
                    egui::Event::Text(text) => Some(text.into_bytes()),
                    egui::Event::Paste(text) => Some(if paste_mode {
                        format!("\x1b[200~{text}\x1b[201~").into_bytes()
                    } else {
                        text.into_bytes()
                    }),
                    egui::Event::Key {
                        key,
                        pressed: true,
                        modifiers,
                        ..
                    } => key_bytes(key, modifiers, application_cursor),
                    _ => None,
                };
                if let Some(bytes) = bytes {
                    self.selection = None;
                    self.terminal
                        .state
                        .lock()
                        .unwrap()
                        .parser
                        .screen_mut()
                        .set_scrollback(0);
                    ctx.request_repaint();
                    self.error = self.terminal.input(bytes).err();
                }
            }
        }
    }
}

#[derive(Clone, Copy)]
struct Selection {
    anchor: (u16, u16),
    focus: (u16, u16),
}
impl Selection {
    fn bounds(self, screen: &vt100::Screen) -> ((u16, u16), (u16, u16)) {
        let (rows, cols) = screen.size();
        let clamp = |(row, col): (u16, u16)| (row.min(rows.get() - 1), col.min(cols.get()));
        let a = clamp(self.anchor);
        let b = clamp(self.focus);
        let (mut start, mut end) = (a.min(b), a.max(b));
        // Selecting either half of a wide character copies the whole character.
        if screen
            .cell(start.0, start.1)
            .is_some_and(|c| c.is_wide_continuation())
        {
            start.1 = start.1.saturating_sub(1);
        }
        if screen
            .cell(end.0, end.1)
            .is_some_and(|c| c.is_wide_continuation())
        {
            end.1 = end.1.saturating_add(1).min(cols.get());
        }
        (start, end)
    }
}
fn cell_at(
    pos: egui::Pos2,
    rect: egui::Rect,
    cell: egui::Vec2,
    rows: u16,
    cols: u16,
) -> (u16, u16) {
    let row = ((pos.y - rect.top()) / cell.y)
        .floor()
        .clamp(0.0, f32::from(rows - 1)) as u16;
    let col = ((pos.x - rect.left()) / cell.x)
        .round()
        .clamp(0.0, f32::from(cols)) as u16;
    (row, col)
}
fn copy_text(screen: &vt100::Screen, selection: Option<Selection>) -> String {
    match selection {
        Some(selection) => {
            let ((sr, sc), (er, ec)) = selection.bounds(screen);
            screen.contents_between(sr, sc, er, ec)
        }
        None => screen.contents(),
    }
}
fn scroll(screen: &mut vt100::Screen, lines: i32) {
    let offset = screen.scrollback();
    screen.set_scrollback(if lines >= 0 {
        offset.saturating_add(lines as usize)
    } else {
        offset.saturating_sub(lines.unsigned_abs() as usize)
    });
}
fn history_key(key: egui::Key, modifiers: egui::Modifiers, rows: u16) -> Option<i32> {
    if !modifiers.shift || modifiers.ctrl || modifiers.alt || modifiers.mac_cmd {
        return None;
    }
    match key {
        egui::Key::PageUp => Some(i32::from(rows.saturating_sub(1))),
        egui::Key::PageDown => Some(-i32::from(rows.saturating_sub(1))),
        egui::Key::Home => Some(i32::MAX),
        egui::Key::End => Some(i32::MIN),
        _ => None,
    }
}
fn key_bytes(key: egui::Key, modifiers: egui::Modifiers, application: bool) -> Option<Vec<u8>> {
    use egui::Key;
    // Command belongs to the macOS application, not to the guest terminal.
    if modifiers.mac_cmd {
        return None;
    }
    if modifiers.ctrl {
        let control = match key {
            Key::A => Some(1),
            Key::B => Some(2),
            Key::C => Some(3),
            Key::D => Some(4),
            Key::E => Some(5),
            Key::F => Some(6),
            Key::G => Some(7),
            Key::H => Some(8),
            Key::I => Some(9),
            Key::J => Some(10),
            Key::K => Some(11),
            Key::L => Some(12),
            Key::M => Some(13),
            Key::N => Some(14),
            Key::O => Some(15),
            Key::P => Some(16),
            Key::Q => Some(17),
            Key::R => Some(18),
            Key::S => Some(19),
            Key::T => Some(20),
            Key::U => Some(21),
            Key::V => Some(22),
            Key::W => Some(23),
            Key::X => Some(24),
            Key::Y => Some(25),
            Key::Z => Some(26),
            Key::Space | Key::Num2 => Some(0),
            Key::OpenBracket => Some(27),
            Key::Backslash | Key::Pipe => Some(28),
            Key::CloseBracket => Some(29),
            Key::Num6 => Some(30),
            Key::Minus => Some(31),
            _ => None,
        };
        if let Some(control) = control {
            return Some(if modifiers.alt {
                vec![27, control]
            } else {
                vec![control]
            });
        }
    }
    // xterm PC-style modifiers: 1 + Shift + 2*Alt + 4*Control.
    // https://www.xfree86.org/current/ctlseqs.html#PC-Style%20Function%20Keys
    let modifier =
        1 + u8::from(modifiers.shift) + 2 * u8::from(modifiers.alt) + 4 * u8::from(modifiers.ctrl);
    let cursor = match key {
        Key::ArrowUp => Some('A'),
        Key::ArrowDown => Some('B'),
        Key::ArrowRight => Some('C'),
        Key::ArrowLeft => Some('D'),
        Key::Home => Some('H'),
        Key::End => Some('F'),
        _ => None,
    };
    let function = match key {
        Key::F1 => Some('P'),
        Key::F2 => Some('Q'),
        Key::F3 => Some('R'),
        Key::F4 => Some('S'),
        _ => None,
    };
    if let Some(final_byte) = cursor.or(function) {
        return Some(if modifier > 1 {
            format!("\x1b[1;{modifier}{final_byte}").into_bytes()
        } else {
            format!(
                "\x1b{}{final_byte}",
                if application || function.is_some() {
                    'O'
                } else {
                    '['
                }
            )
            .into_bytes()
        });
    }
    let numbered = match key {
        Key::Insert => Some(2),
        Key::Delete => Some(3),
        Key::PageUp => Some(5),
        Key::PageDown => Some(6),
        Key::F5 => Some(15),
        Key::F6 => Some(17),
        Key::F7 => Some(18),
        Key::F8 => Some(19),
        Key::F9 => Some(20),
        Key::F10 => Some(21),
        Key::F11 => Some(23),
        Key::F12 => Some(24),
        _ => None,
    };
    if let Some(number) = numbered {
        return Some(if modifier > 1 {
            format!("\x1b[{number};{modifier}~").into_bytes()
        } else {
            format!("\x1b[{number}~").into_bytes()
        });
    }
    let mut bytes = match key {
        Key::Enter => vec![13],
        Key::Backspace => vec![if modifiers.ctrl { 8 } else { 127 }],
        Key::Tab if !modifiers.ctrl && !modifiers.alt => {
            if modifiers.shift {
                b"\x1b[Z".to_vec()
            } else {
                vec![9]
            }
        }
        Key::Escape => vec![27],
        _ => return None,
    };
    if modifiers.alt {
        bytes.insert(0, 27);
    }
    Some(bytes)
}
fn color(c: vt100::Color, default: Color32) -> Color32 {
    match c {
        vt100::Color::Default => default,
        vt100::Color::Rgb(r, g, b) => Color32::from_rgb(r, g, b),
        vt100::Color::Idx(i) => {
            const BASIC: [[u8; 3]; 16] = [
                [0, 0, 0],
                [205, 49, 49],
                [13, 188, 121],
                [229, 229, 16],
                [36, 114, 200],
                [188, 63, 188],
                [17, 168, 205],
                [229, 229, 229],
                [102, 102, 102],
                [241, 76, 76],
                [35, 209, 139],
                [245, 245, 67],
                [59, 142, 234],
                [214, 112, 214],
                [41, 184, 219],
                [255, 255, 255],
            ];
            let [r, g, b] = if i < 16 {
                BASIC[i as usize]
            } else if i >= 232 {
                [8 + (i - 232) * 10; 3]
            } else {
                let n = i - 16;
                let value = |v: u8| if v == 0 { 0 } else { 55 + v * 40 };
                [value(n / 36), value(n / 6 % 6), value(n % 6)]
            };
            Color32::from_rgb(r, g, b)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    fn terminal_frame(
        ctx: &egui::Context,
        view: &mut TerminalWindow,
        mut events: Vec<egui::Event>,
        modifiers: egui::Modifiers,
    ) -> egui::PlatformOutput {
        events.insert(0, egui::Event::ModifiersChanged(modifiers));
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(960.0, 640.0),
                )),
                events,
                ..Default::default()
            },
            |root| {
                egui::CentralPanel::default().show(root, |ui| view.contents(ui));
            },
        );
        output.textures_delta.clear();
        output.platform_output
    }

    #[test]
    fn terminal_key_modifiers_preserve_shell_and_application_modes() {
        use egui::{Key, Modifiers as M};
        for (key, modifiers, application, expected) in [
            (Key::G, M::CTRL, false, &b"\x07"[..]),
            (Key::J, M::CTRL, false, &b"\n"[..]),
            (Key::M, M::CTRL, false, &b"\r"[..]),
            (Key::Y, M::CTRL, false, &b"\x19"[..]),
            (Key::OpenBracket, M::CTRL, false, &b"\x1b"[..]),
            (Key::Space, M::CTRL, false, &b"\0"[..]),
            (Key::Home, M::NONE, false, &b"\x1b[H"[..]),
            (Key::Home, M::NONE, true, &b"\x1bOH"[..]),
            (Key::ArrowLeft, M::CTRL, true, &b"\x1b[1;5D"[..]),
            (Key::ArrowRight, M::SHIFT | M::ALT, false, &b"\x1b[1;4C"[..]),
            (Key::F5, M::SHIFT | M::CTRL, false, &b"\x1b[15;6~"[..]),
            (Key::Tab, M::SHIFT, false, &b"\x1b[Z"[..]),
            (Key::Backspace, M::ALT, false, &b"\x1b\x7f"[..]),
            (Key::Backspace, M::CTRL, false, &b"\x08"[..]),
        ] {
            assert_eq!(
                key_bytes(key, modifiers, application).as_deref(),
                Some(expected),
                "{key:?} {modifiers:?}"
            );
        }
        for key in [Key::ArrowLeft, Key::Home, Key::Backspace, Key::A] {
            assert_eq!(key_bytes(key, M::MAC_CMD | M::COMMAND, false), None);
        }
    }

    #[test]
    #[cfg(unix)]
    #[ignore = "requires installed xterm-256color terminfo and a native PTY"]
    fn terminal_keys_match_terminfo_through_a_real_pty() {
        use egui::{Key, Modifiers as M};
        use std::os::unix::fs::PermissionsExt;
        let cases = [
            (Key::F1, M::NONE, "kf1"),
            (Key::F2, M::NONE, "kf2"),
            (Key::F3, M::NONE, "kf3"),
            (Key::F4, M::NONE, "kf4"),
            (Key::F5, M::NONE, "kf5"),
            (Key::F6, M::NONE, "kf6"),
            (Key::F7, M::NONE, "kf7"),
            (Key::F8, M::NONE, "kf8"),
            (Key::F9, M::NONE, "kf9"),
            (Key::F10, M::NONE, "kf10"),
            (Key::F11, M::NONE, "kf11"),
            (Key::F12, M::NONE, "kf12"),
            (Key::F1, M::SHIFT, "kf13"),
            (Key::F5, M::SHIFT, "kf17"),
            (Key::F1, M::CTRL, "kf25"),
            (Key::F5, M::CTRL, "kf29"),
            (Key::F5, M::CTRL | M::SHIFT, "kf41"),
            (Key::F1, M::ALT, "kf49"),
            (Key::F5, M::ALT, "kf53"),
            (Key::ArrowLeft, M::NONE, "kcub1"),
            (Key::ArrowUp, M::NONE, "kcuu1"),
            (Key::ArrowRight, M::SHIFT, "kRIT"),
            (Key::ArrowLeft, M::SHIFT, "kLFT"),
            (Key::Home, M::NONE, "khome"),
            (Key::End, M::NONE, "kend"),
            (Key::Insert, M::NONE, "kich1"),
            (Key::Delete, M::NONE, "kdch1"),
            (Key::Delete, M::SHIFT, "kDC"),
            (Key::PageUp, M::NONE, "kpp"),
            (Key::PageDown, M::NONE, "knp"),
            (Key::PageUp, M::SHIFT, "kPRV"),
            (Key::Tab, M::SHIFT, "kcbt"),
        ];
        let mut expected = Vec::new();
        let mut events = Vec::new();
        let event = |key, modifiers| egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        };
        for (key, modifiers, capability) in cases {
            let reference = std::process::Command::new("tput")
                .args(["-T", "xterm-256color", capability])
                .output()
                .unwrap();
            assert!(
                reference.status.success() && !reference.stdout.is_empty(),
                "Missing {capability}"
            );
            expected.extend(reference.stdout);
            events.push(event(key, modifiers));
        }
        for (index, key) in [
            Key::A,
            Key::B,
            Key::C,
            Key::D,
            Key::E,
            Key::F,
            Key::G,
            Key::H,
            Key::I,
            Key::J,
            Key::K,
            Key::L,
            Key::M,
            Key::N,
            Key::O,
            Key::P,
            Key::Q,
            Key::R,
            Key::S,
            Key::T,
            Key::U,
            Key::V,
            Key::W,
            Key::X,
            Key::Y,
            Key::Z,
        ]
        .into_iter()
        .enumerate()
        {
            events.push(event(key, M::CTRL));
            expected.push(index as u8 + 1);
        }
        let root = tempfile::tempdir().unwrap();
        let cli = root.path().join("test-cli");
        crate::test_support::write_executable(&cli, format!("#!/bin/sh\ncd -- \"$(dirname -- \"$0\")\"\nstty raw -echo\nprintf '\\033[?1h\\033[?1049hready\\r\\n'\ndd bs=1 count={} of=input 2>/dev/null\nexec sleep 30\n", expected.len())).unwrap();
        std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o700)).unwrap();
        let ctx = egui::Context::default();
        let mut view = TerminalWindow::new(
            &ctx,
            Runtime {
                executable: cli,
                state_dir: None,
            },
            "terminfo fixture".into(),
        );
        wait_until(|| {
            view.terminal
                .state
                .lock()
                .unwrap()
                .parser
                .screen()
                .contents()
                .contains("ready")
        });
        terminal_frame(&ctx, &mut view, vec![], M::NONE);
        terminal_frame(&ctx, &mut view, vec![], M::NONE);
        if cfg!(target_os = "macos") {
            let output = terminal_frame(
                &ctx,
                &mut view,
                vec![egui::Event::Copy, egui::Event::Cut],
                M::MAC_CMD | M::COMMAND,
            );
            assert!(output.commands.iter().any(|command| matches!(command,
                egui::OutputCommand::CopyText(text) if text.contains("ready"))));
        }
        // Drain each key before the next to exercise the actual bounded input
        // queue without turning this compatibility test into a burst stress test.
        let mut received = 0;
        for event in events {
            let modifiers = match event {
                egui::Event::Key { modifiers, .. } => modifiers,
                _ => unreachable!(),
            };
            terminal_frame(&ctx, &mut view, vec![event], modifiers);
            wait_until(|| {
                std::fs::metadata(root.path().join("input")).is_ok_and(|m| m.len() > received)
            });
            received = std::fs::metadata(root.path().join("input")).unwrap().len();
        }
        wait_until(|| {
            std::fs::metadata(root.path().join("input"))
                .is_ok_and(|m| m.len() == expected.len() as u64)
        });
        assert_eq!(std::fs::read(root.path().join("input")).unwrap(), expected);
        let state = view.terminal.state.clone();
        drop(view);
        wait_until(|| state.lock().unwrap().exited);
    }

    #[test]
    #[cfg(unix)]
    fn accessible_terminal_can_return_to_controls_without_sending_the_shortcut() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let cli = root.path().join("test-cli");
        crate::test_support::write_executable(&cli, "#!/bin/sh\ncd -- \"$(dirname -- \"$0\")\"\nstty raw -echo\nprintf 'ready\\r\\n'\ndd bs=1 count=4 of=input 2>/dev/null\nexec sleep 30\n").unwrap();
        std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o700)).unwrap();
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut view = TerminalWindow::new(
            &ctx,
            Runtime {
                executable: cli,
                state_dir: None,
            },
            "keyboard fixture".into(),
        );
        wait_until(|| {
            view.terminal
                .state
                .lock()
                .unwrap()
                .parser
                .screen()
                .contents()
                .contains("ready")
        });
        let frame = |view: &mut TerminalWindow, events, modifiers| {
            terminal_frame(&ctx, view, events, modifiers)
        };
        let key = |key, modifiers| egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        };
        frame(&mut view, vec![], egui::Modifiers::NONE);
        let output = frame(&mut view, vec![], egui::Modifiers::NONE);
        let tree = output.accesskit_update.unwrap();
        let (terminal_id, node) = tree
            .nodes
            .iter()
            .find(|(_, n)| n.role() == egui::Role::Terminal)
            .expect("terminal accessibility node");
        assert_eq!(node.label(), Some("keyboard fixture terminal, Connected"));
        assert!(node.value().unwrap().contains("ready"));
        assert!(node.description().unwrap().contains("Shift+Escape"));
        assert_eq!(tree.focus, *terminal_id);

        let output = frame(
            &mut view,
            vec![key(egui::Key::Escape, egui::Modifiers::SHIFT)],
            egui::Modifiers::SHIFT,
        );
        assert!(!view.focused(&ctx));
        let tree = output.accesskit_update.unwrap();
        assert!(
            tree.nodes
                .iter()
                .any(|(id, n)| *id == tree.focus && n.label() == Some("Copy screen"))
        );
        let output = frame(
            &mut view,
            vec![key(egui::Key::Enter, egui::Modifiers::NONE)],
            egui::Modifiers::NONE,
        );
        assert!(output.commands.iter().any(|command| matches!(command, egui::OutputCommand::CopyText(text) if text.contains("ready"))));
        frame(
            &mut view,
            vec![key(egui::Key::Tab, egui::Modifiers::NONE)],
            egui::Modifiers::NONE,
        );
        assert!(
            view.focused(&ctx),
            "Tab from the controls must return to the shell"
        );
        frame(&mut view, vec![], egui::Modifiers::NONE);
        frame(
            &mut view,
            vec![
                key(egui::Key::Escape, egui::Modifiers::NONE),
                key(egui::Key::Tab, egui::Modifiers::NONE),
                egui::Event::Text("x".into()),
                key(egui::Key::Enter, egui::Modifiers::NONE),
            ],
            egui::Modifiers::NONE,
        );
        wait_until(|| std::fs::read(root.path().join("input")).is_ok_and(|data| data.len() == 4));
        assert_eq!(
            std::fs::read(root.path().join("input")).unwrap(),
            b"\x1b\tx\r"
        );
        let state = view.terminal.state.clone();
        drop(view);
        wait_until(|| state.lock().unwrap().exited);
    }

    #[cfg(unix)]
    fn shell_fixture() -> (tempfile::TempDir, Runtime) {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("test-cli");
        crate::test_support::write_executable(&path, "#!/bin/sh\nprintf 'ready\\n'\nwhile IFS= read -r line; do printf 'got:%s\\n' \"$line\"; done\n").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        (
            root,
            Runtime {
                executable: path,
                state_dir: None,
            },
        )
    }
    #[cfg(unix)]
    fn wait_until(condition: impl Fn() -> bool) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !condition() {
            assert!(
                std::time::Instant::now() < deadline,
                "shell did not respond"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    #[test]
    #[cfg(unix)]
    fn hidden_terminal_output_stays_current_without_requesting_repaints() {
        use std::sync::atomic::AtomicUsize;
        let (_root, runtime) = shell_fixture();
        let ctx = egui::Context::default();
        let requests = Arc::new(AtomicUsize::new(0));
        let observed = requests.clone();
        // Observe every request, including those coalesced behind an already
        // scheduled repaint; a delayed hidden repaint must still fail here.
        ctx.set_repaint_observer(move |_| {
            observed.fetch_add(1, Ordering::SeqCst);
        });
        let mut terminals = Terminals::default();
        terminals
            .open_machine(&ctx, runtime.clone(), "first".into())
            .unwrap();
        terminals
            .open_machine(&ctx, runtime, "second".into())
            .unwrap();
        let first = terminals.sessions[0].view.terminal.state.clone();
        let second = terminals.sessions[1].view.terminal.state.clone();
        wait_until(|| {
            first
                .lock()
                .unwrap()
                .parser
                .screen()
                .contents()
                .contains("ready")
                && second
                    .lock()
                    .unwrap()
                    .parser
                    .screen()
                    .contents()
                    .contains("ready")
        });
        // App::logic calls this even when native occlusion skips App::ui.
        terminals.update_visibility(false);
        terminals.sessions[1]
            .view
            .terminal
            .input(b"hidden-sync\n".to_vec())
            .unwrap();
        wait_until(|| {
            second
                .lock()
                .unwrap()
                .parser
                .screen()
                .contents()
                .contains("got:hidden-sync")
        });
        requests.store(0, Ordering::SeqCst);
        terminals.sessions[1]
            .view
            .terminal
            .input(b"hidden-output\n".to_vec())
            .unwrap();
        // The reply's line ending can arrive after its text. Wait for it too, so it
        // is not counted below as a repaint requested by the other tab.
        wait_until(|| {
            let state = second.lock().unwrap();
            let screen = state.parser.screen();
            screen.contents().contains("got:hidden-output") && screen.cursor_position().1 == 0
        });
        assert_eq!(
            requests.load(Ordering::SeqCst),
            0,
            "hidden output requested a repaint"
        );
        assert!(!second.lock().unwrap().exited);

        // Showing the app keeps the buffered text and re-enables the selected
        // shell; output from another tab still does not wake the window.
        terminals.update_visibility(true);
        requests.store(0, Ordering::SeqCst);
        terminals.sessions[0]
            .view
            .terminal
            .input(b"other-tab\n".to_vec())
            .unwrap();
        wait_until(|| {
            first
                .lock()
                .unwrap()
                .parser
                .screen()
                .contents()
                .contains("got:other-tab")
        });
        assert_eq!(
            requests.load(Ordering::SeqCst),
            0,
            "inactive tab requested a repaint"
        );
        terminals.sessions[1]
            .view
            .terminal
            .input(b"visible-output\n".to_vec())
            .unwrap();
        wait_until(|| {
            second
                .lock()
                .unwrap()
                .parser
                .screen()
                .contents()
                .contains("got:visible-output")
                && requests.load(Ordering::SeqCst) > 0
        });
        assert!(
            second
                .lock()
                .unwrap()
                .parser
                .screen()
                .contents()
                .contains("got:hidden-output")
        );
        drop(terminals);
        wait_until(|| first.lock().unwrap().exited && second.lock().unwrap().exited);
    }

    #[test]
    #[cfg(unix)]
    fn shells_survive_switching_and_hiding_and_close_independently() {
        let (_root, runtime) = shell_fixture();
        let ctx = egui::Context::default();
        let mut terminals = Terminals::default();
        terminals
            .open_machine(&ctx, runtime.clone(), "first".into())
            .unwrap();
        let first = terminals.sessions[0].view.terminal.state.clone();
        terminals.sessions[0]
            .view
            .terminal
            .input(b"first-only\n".to_vec())
            .unwrap();
        terminals
            .open_machine(&ctx, runtime, "second".into())
            .unwrap();
        let second_id = terminals.sessions[1].id;
        let second = terminals.sessions[1].view.terminal.state.clone();
        terminals.sessions[1]
            .view
            .terminal
            .input(b"second-only\n".to_vec())
            .unwrap();
        wait_until(|| {
            first
                .lock()
                .unwrap()
                .parser
                .screen()
                .contents()
                .contains("got:first-only")
                && second
                    .lock()
                    .unwrap()
                    .parser
                    .screen()
                    .contents()
                    .contains("got:second-only")
        });
        assert!(
            !first
                .lock()
                .unwrap()
                .parser
                .screen()
                .contents()
                .contains("second-only")
        );
        terminals.open = false;
        terminals.ui(&ctx, true);
        assert!(!first.lock().unwrap().exited);
        assert!(!second.lock().unwrap().exited);
        assert!(!terminals.focused(&ctx));
        terminals.selected = 0;
        terminals.end_selected();
        wait_until(|| first.lock().unwrap().exited);
        assert_eq!(terminals.sessions[0].id, second_id);
        terminals.sessions[0]
            .view
            .terminal
            .input(b"still-usable\n".to_vec())
            .unwrap();
        wait_until(|| {
            second
                .lock()
                .unwrap()
                .parser
                .screen()
                .contents()
                .contains("got:still-usable")
        });
        drop(terminals);
        wait_until(|| second.lock().unwrap().exited);
    }
    #[test]
    #[cfg(unix)]
    fn reopening_an_inline_console_keeps_its_machine_shell() {
        let (_root, runtime) = shell_fixture();
        let ctx = egui::Context::default();
        let mut terminals = Terminals::default();
        terminals.open_inline(&ctx, &runtime, "one").unwrap();
        let id = terminals.sessions[0].id;
        terminals.open_inline(&ctx, &runtime, "two").unwrap();
        terminals.open_inline(&ctx, &runtime, "one").unwrap();
        assert_eq!(terminals.sessions.len(), 2);
        assert_eq!(terminals.sessions[terminals.selected].id, id);
        let mut output = ctx.run_ui(Default::default(), |ui| {
            assert!(terminals.inline_contents(ui, &runtime, "one"));
            assert!(!terminals.inline_contents(ui, &runtime, "three"));
        });
        output.textures_delta.clear();
    }
    /// A container's shell lives in its Terminal tab: asking for it again returns
    /// to the same shell, and only the container on screen draws and repaints.
    #[test]
    #[cfg(unix)]
    fn a_containers_tab_keeps_and_shows_only_its_own_shell() {
        let (_root, runtime) = shell_fixture();
        let ctx = egui::Context::default();
        let mut terminals = Terminals::default();
        for (id, container) in [(1, "web-id"), (2, "cache-id")] {
            terminals.sessions.push(Session {
                id,
                source: Source::Container(container.into(), container.into()),
                view: TerminalWindow::new(&ctx, runtime.clone(), "one".into()),
            });
        }
        terminals.open = true;

        terminals
            .open_inline_container(&ctx, "web-id", "web")
            .unwrap();
        assert_eq!(terminals.sessions.len(), 2, "the open shell is reused");
        assert_eq!(terminals.sessions[terminals.selected].id, 1);

        terminals.inline_container_visibility(Some("cache-id"));
        let shown: Vec<bool> = terminals
            .sessions
            .iter()
            .map(|s| s.view.visible.load(Ordering::Relaxed))
            .collect();
        assert_eq!(shown, [false, true]);
        terminals.inline_container_visibility(None);
        assert!(
            terminals
                .sessions
                .iter()
                .all(|s| !s.view.visible.load(Ordering::Relaxed))
        );

        let mut output = ctx.run_ui(Default::default(), |ui| {
            assert!(terminals.inline_container_contents(ui, "cache-id"));
            assert!(!terminals.inline_container_contents(ui, "no-such-container"));
        });
        output.textures_delta.clear();
    }
    #[test]
    #[cfg(unix)]
    fn session_limit_preserves_open_shells_and_releases_on_close() {
        let (_root, runtime) = shell_fixture();
        let ctx = egui::Context::default();
        let mut terminals = Terminals::default();
        for _ in 0..MAX_SESSIONS {
            terminals
                .open_machine(&ctx, runtime.clone(), "same-machine".into())
                .unwrap();
        }
        let ids: Vec<_> = terminals.sessions.iter().map(|s| s.id).collect();
        assert!(
            terminals
                .open_machine(&ctx, runtime.clone(), "overflow".into())
                .is_err()
        );
        assert_eq!(
            ids,
            terminals.sessions.iter().map(|s| s.id).collect::<Vec<_>>()
        );
        let closed = terminals.sessions[terminals.selected]
            .view
            .terminal
            .state
            .clone();
        terminals.end_selected();
        wait_until(|| closed.lock().unwrap().exited);
        terminals
            .open_machine(&ctx, runtime, "replacement".into())
            .unwrap();
        assert_eq!(terminals.sessions.len(), MAX_SESSIONS);
        assert!(terminals.sessions.last().unwrap().id > *ids.last().unwrap());
        let states: Vec<_> = terminals
            .sessions
            .iter()
            .map(|s| s.view.terminal.state.clone())
            .collect();
        drop(terminals);
        wait_until(|| states.iter().all(|s| s.lock().unwrap().exited));
    }
    use std::num::NonZeroU16;
    fn parser(rows: u16, cols: u16) -> vt100::Parser {
        vt100::Parser::new(
            NonZeroU16::new(rows).unwrap(),
            NonZeroU16::new(cols).unwrap(),
            1000,
        )
    }

    #[test]
    fn selection_preserves_unicode_and_soft_wraps_in_both_directions() {
        let mut p = parser(4, 8);
        p.process("A世界e\u{301}Z\r\nnext".as_bytes());
        let selection = Selection {
            anchor: (0, 2),
            focus: (0, 4),
        };
        assert_eq!(copy_text(p.screen(), Some(selection)), "世界");
        assert_eq!(
            copy_text(
                p.screen(),
                Some(Selection {
                    anchor: selection.focus,
                    focus: selection.anchor
                })
            ),
            "世界"
        );
        assert_eq!(
            copy_text(
                p.screen(),
                Some(Selection {
                    anchor: (0, 5),
                    focus: (1, 4)
                })
            ),
            "e\u{301}Z\nnext"
        );
        let mut wrapped = parser(4, 4);
        wrapped.process(b"abcdefgh");
        assert_eq!(
            copy_text(
                wrapped.screen(),
                Some(Selection {
                    anchor: (0, 0),
                    focus: (1, 4)
                })
            ),
            "abcdefgh"
        );
        // A resize between selection and copy remains bounded by the current screen.
        assert_eq!(
            copy_text(
                wrapped.screen(),
                Some(Selection {
                    anchor: (200, 200),
                    focus: (200, 210)
                })
            ),
            ""
        );
    }

    #[test]
    fn history_scrolling_is_bounded_and_copy_reads_the_visible_history() {
        let mut p = parser(3, 20);
        for i in 0..30 {
            p.process(format!("row-{i}\r\n").as_bytes());
        }
        let latest = p.screen().contents();
        scroll(p.screen_mut(), i32::MAX);
        assert_eq!(p.screen().scrollback(), p.screen().scrollback_len());
        assert!(copy_text(p.screen(), None).contains("row-0"));
        scroll(p.screen_mut(), i32::MIN);
        assert_eq!(p.screen().scrollback(), 0);
        assert_eq!(p.screen().contents(), latest);
    }

    #[test]
    fn history_shortcuts_leave_shell_navigation_and_interrupts_intact() {
        assert_eq!(
            history_key(egui::Key::PageUp, egui::Modifiers::SHIFT, 24),
            Some(23)
        );
        assert_eq!(
            history_key(egui::Key::PageDown, egui::Modifiers::SHIFT, 24),
            Some(-23)
        );
        assert_eq!(
            history_key(egui::Key::PageUp, egui::Modifiers::NONE, 24),
            None
        );
        assert_eq!(
            key_bytes(egui::Key::PageUp, egui::Modifiers::NONE, false),
            Some(b"\x1b[5~".to_vec())
        );
        assert_eq!(
            key_bytes(egui::Key::C, egui::Modifiers::CTRL, false),
            Some(vec![3])
        );
        assert_eq!(
            key_bytes(egui::Key::ArrowUp, egui::Modifiers::NONE, true),
            Some(b"\x1bOA".to_vec())
        );
    }
}
