use crate::design::{self, Icon};
use eframe::egui::{self, Key, Modifiers, RichText};
use smol_studio::docker::Kind;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Destination {
    Home,
    ActivityMonitor,
    Machines,
    Networking,
    Kubernetes,
    Docker(Kind),
    Account,
    Help,
    Settings,
}

impl Destination {
    pub const ALL: [Self; 11] = [
        Self::Home,
        Self::ActivityMonitor,
        Self::Machines,
        Self::Docker(Kind::Containers),
        Self::Docker(Kind::Images),
        Self::Kubernetes,
        Self::Networking,
        Self::Docker(Kind::Volumes),
        Self::Account,
        Self::Help,
        Self::Settings,
    ];

    fn details(self) -> (&'static str, Icon, Key) {
        match self {
            Self::ActivityMonitor => (
                crate::desktop_menu::model::ACTIVITY_MONITOR_TITLE,
                Icon::Activity,
                Key::Num9,
            ),
            Self::Home => ("Home", Icon::Home, Key::Num0),
            Self::Machines => ("Virtual Machines", Icon::Machine, Key::Num1),
            Self::Kubernetes => ("Kubernetes", Icon::Kubernetes, Key::Num8),
            Self::Docker(Kind::Containers) => ("Containers", Icon::Containers, Key::Num2),
            Self::Docker(Kind::Images) => ("Images", Icon::Image, Key::Num4),
            Self::Docker(Kind::Volumes) => ("Volumes", Icon::Volume, Key::Num5),
            Self::Networking => ("Networking", Icon::Network, Key::Num3),
            Self::Docker(Kind::Networks) => ("Container networking", Icon::Network, Key::Num6),
            Self::Account => ("Account", Icon::Cloud, Key::Num7),
            Self::Help => ("Help", Icon::Help, Key::F1),
            Self::Settings => ("Settings", Icon::Settings, Key::Comma),
        }
    }

    pub fn label(self) -> &'static str {
        self.details().0
    }

    pub fn icon(self) -> Icon {
        self.details().1
    }

    fn shortcut(self) -> egui::KeyboardShortcut {
        let modifiers = if self == Self::Help {
            Modifiers::NONE
        } else {
            Modifiers::COMMAND
        };
        egui::KeyboardShortcut::new(modifiers, self.details().2)
    }

    pub fn hint(self, ctx: &egui::Context) -> String {
        ctx.format_shortcut(&self.shortcut())
    }
}

/// What choosing a Go to row does.
#[derive(Clone, Debug, PartialEq)]
pub enum Choice {
    Page(Destination),
    /// A machine, container or Compose project, opened as its menu bar entry opens it.
    Workload(Destination, crate::desktop_menu::model::Action),
    Cluster(String),
}

/// One row the Go to switcher can offer: a page or a named object.
pub struct Item {
    name: String,
    /// Shown at the right of the row: a page's shortcut, an object's kind.
    detail: String,
    icon: Icon,
    enabled: bool,
    choice: Choice,
    /// Other words a page answers to.
    terms: &'static [&'static str],
}

impl Item {
    pub fn pages(ctx: &egui::Context, docker_busy: bool) -> impl Iterator<Item = Self> {
        Destination::ALL.into_iter().map(move |page| Self {
            name: page.label().into(),
            detail: page.hint(ctx),
            icon: page.icon(),
            enabled: !docker_busy || !matches!(page, Destination::Docker(_)),
            choice: Choice::Page(page),
            terms: match page {
                Destination::Networking => &[
                    "published ports on this computer",
                    "container networks",
                    "host networks",
                ],
                Destination::Docker(Kind::Volumes) => &["storage"],
                _ => &[],
            },
        })
    }

    pub fn object(name: &str, detail: &str, icon: Icon, enabled: bool, choice: Choice) -> Self {
        Self {
            name: name.into(),
            detail: detail.into(),
            icon,
            enabled,
            choice,
            terms: &[],
        }
    }

    fn is_page(&self) -> bool {
        matches!(self.choice, Choice::Page(_))
    }

    fn rank(&self, query: &str) -> Option<u8> {
        std::iter::once(self.name.as_str())
            .chain(self.terms.iter().copied())
            .filter_map(|text| rank(query, &text.to_lowercase()))
            .min()
    }
}

/// How well a lowercase `query` matches `text`, best first: 0 a prefix, 1 the
/// start of a word, 2 anywhere, 3 its letters in order from the start of a
/// word, 4 one typo away from the start of a word. None when nothing fits.
fn rank(query: &str, text: &str) -> Option<u8> {
    let word_starts = || {
        text.char_indices()
            .filter(|&(i, _)| {
                i == 0
                    || !text[..i]
                        .chars()
                        .next_back()
                        .is_some_and(char::is_alphanumeric)
            })
            .map(|(i, _)| &text[i..])
    };
    if text.starts_with(query) {
        Some(0)
    } else if word_starts().any(|word| word.starts_with(query)) {
        Some(1)
    } else if text.contains(query) {
        Some(2)
    } else if word_starts().any(|word| in_order(query, word)) {
        Some(3)
    } else if query.chars().count() >= 4 && word_starts().any(|word| one_typo(query, word)) {
        Some(4)
    } else {
        None
    }
}

/// Whether `query`'s letters appear in order in `text`, the first one first.
fn in_order(query: &str, text: &str) -> bool {
    let mut letters = text.chars();
    query.chars().next() == text.chars().next() && query.chars().all(|q| letters.any(|t| t == q))
}

/// Whether some prefix of `text` is one insertion, deletion, substitution or
/// swap of neighbouring letters away from `query`.
fn one_typo(query: &str, text: &str) -> bool {
    let q: Vec<char> = query.chars().collect();
    let t: Vec<char> = text.chars().take(q.len() + 1).collect();
    (q.len().saturating_sub(1)..=t.len().min(q.len() + 1)).any(|len| {
        let t = &t[..len];
        // Optimal string alignment distance, cut off above one.
        let mut rows = vec![(0..=t.len()).collect::<Vec<_>>()];
        for i in 1..=q.len() {
            let mut row = vec![i; t.len() + 1];
            for j in 1..=t.len() {
                let cost = usize::from(q[i - 1] != t[j - 1]);
                row[j] = (rows[i - 1][j] + 1)
                    .min(row[j - 1] + 1)
                    .min(rows[i - 1][j - 1] + cost);
                if i > 1 && j > 1 && q[i - 1] == t[j - 2] && q[i - 2] == t[j - 1] {
                    row[j] = row[j].min(rows[i - 2][j - 2] + 1);
                }
            }
            rows.push(row);
        }
        rows[q.len()][t.len()] <= 1
    })
}

/// The rows to show for `query`: every page when it is empty, otherwise every
/// page and object that matches, best first and pages first within a rank.
fn matches(items: &[Item], query: &str) -> Vec<usize> {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return (0..items.len()).filter(|&i| items[i].is_page()).collect();
    }
    let mut ranked: Vec<_> = items
        .iter()
        .enumerate()
        .filter_map(|(i, item)| Some((item.rank(&query)?, !item.is_page(), i)))
        .collect();
    ranked.sort();
    ranked.into_iter().take(MAX_ROWS).map(|(.., i)| i).collect()
}

const MAX_ROWS: usize = 50;

#[derive(Default)]
pub struct Switcher {
    pub open: bool,
    query: String,
    selected: usize,
    focus: bool,
}

impl Switcher {
    pub fn open(&mut self) {
        self.open = true;
        self.query.clear();
        self.selected = 0;
        self.focus = true;
    }

    /// Called before editors and terminals process input; callers gate modal/terminal focus.
    pub fn shortcuts(&mut self, ctx: &egui::Context) -> Option<Destination> {
        if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::K)) {
            if self.open {
                self.open = false;
            } else {
                self.open();
            }
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::Num6)) {
            self.open = false;
            return Some(Destination::Networking);
        }
        for destination in Destination::ALL {
            if ctx.input_mut(|i| i.consume_shortcut(&destination.shortcut())) {
                self.open = false;
                return Some(destination);
            }
        }
        None
    }

    pub fn show(
        &mut self,
        ctx: &egui::Context,
        items: &[Item],
        docker_busy: bool,
    ) -> Option<Choice> {
        if !self.open {
            return None;
        }
        let mut chosen = None;
        let modal = egui::Modal::new(egui::Id::unique("workspace-switcher"))
            .backdrop_color(egui::Color32::TRANSPARENT)
            .frame(design::card(ctx).inner_margin(18))
            .show(ctx, |ui| {
                ui.set_width(440.0);
                ui.horizontal(|ui| {
                    ui.label(design::heading("Go to", 18.0));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("Close").clicked() {
                            self.open = false;
                        }
                    });
                });
                ui.add_space(12.0);
                let search_id = egui::Id::unique("workspace-switcher-search");
                let searching = self.focus || ui.memory(|m| m.has_focus(search_id));
                let (down, up, enter) = ui.input_mut(|i| {
                    (
                        searching && i.consume_key(Modifiers::NONE, Key::ArrowDown),
                        searching && i.consume_key(Modifiers::NONE, Key::ArrowUp),
                        searching && i.consume_key(Modifiers::NONE, Key::Enter),
                    )
                });
                let search = ui.add(
                    egui::TextEdit::singleline(&mut self.query)
                        .id(search_id)
                        .hint_text("Find a page, machine, container or cluster")
                        .desired_width(f32::INFINITY)
                        .margin(egui::Margin::symmetric(10, 9)),
                );
                if self.focus {
                    search.request_focus();
                    self.focus = false;
                }
                // The search keeps focus while arrows move the result highlight.
                ui.memory_mut(|m| {
                    m.set_focus_lock_filter(
                        search.id,
                        egui::EventFilter {
                            vertical_arrows: true,
                            ..Default::default()
                        },
                    );
                });
                let rows = matches(items, &self.query);
                if search.changed() {
                    self.selected = 0;
                }
                self.selected = self.selected.min(rows.len().saturating_sub(1));
                let mut moved = false;
                if !rows.is_empty() {
                    if down {
                        self.selected = (self.selected + 1) % rows.len();
                        moved = true;
                    }
                    if up {
                        self.selected = (self.selected + rows.len() - 1) % rows.len();
                        moved = true;
                    }
                    let item = &items[rows[self.selected]];
                    if enter && item.enabled {
                        chosen = Some(item.choice.clone());
                    }
                }
                ui.add_space(12.0);
                egui::ScrollArea::vertical()
                    .max_height(330.0)
                    .show(ui, |ui| {
                        if rows.is_empty() {
                            ui.label(
                                RichText::new(format!(
                                    "Nothing matches \"{}\".",
                                    self.query.trim()
                                ))
                                .color(design::palette(ui).muted),
                            );
                            ui.add_space(12.0);
                        }
                        for (index, item) in rows.iter().map(|&i| &items[i]).enumerate() {
                            ui.add_enabled_ui(item.enabled, |ui| {
                                let row = design::nav_with_detail(
                                    ui,
                                    self.selected == index,
                                    item.icon,
                                    &item.name,
                                    &item.detail,
                                );
                                if moved && self.selected == index {
                                    row.scroll_to_me(Some(egui::Align::Center));
                                }
                                if row.clicked() {
                                    chosen = Some(item.choice.clone());
                                }
                            });
                        }
                    });
                ui.add_space(12.0);
                ui.separator();
                ui.add_space(6.0);
                ui.label(
                    RichText::new(if docker_busy {
                        "Container views will be available when the current operation finishes."
                    } else {
                        "↑ ↓ to navigate   ·   Enter to open   ·   Esc to close"
                    })
                    .size(11.0)
                    .color(design::palette(ui).muted),
                );
            });
        if modal.should_close() || chosen.is_some() {
            self.open = false;
        }
        chosen
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranks_prefixes_then_words_then_anywhere_then_letters_then_one_typo() {
        for (query, text, expected) in [
            ("kub", "kubernetes", Some(0)),
            ("net", "container networking", Some(1)),
            ("ner", "container networking", Some(2)),
            ("vms", "virtual machines", Some(3)),
            ("kuberentes", "kubernetes", Some(4)),
            ("kubernets", "kubernetes", Some(3)),
            ("kubernetees", "kubernetes", Some(4)),
            ("kybernetes", "kubernetes", Some(4)),
            ("dokcer", "my docker app", Some(4)),
            ("kbx", "kubernetes", None),
            ("vmz", "virtual machines", None),
            ("ima", "virtual machines", None),
            ("kubrnts", "kubernetes", Some(3)),
            ("zzz", "kubernetes", None),
        ] {
            assert_eq!(rank(query, text), expected, "{query} in {text}");
        }
    }

    #[test]
    fn go_to_lists_pages_alone_until_a_query_then_pages_and_objects_by_rank() {
        let ctx = egui::Context::default();
        // Shortcut hints need the fonts a first frame loads.
        ctx.run_ui(Default::default(), |_| {})
            .textures_delta
            .clear();
        let object = |name: &str| {
            Item::object(
                name,
                "Container",
                Icon::Containers,
                true,
                Choice::Cluster(name.into()),
            )
        };
        let mut items: Vec<_> = Item::pages(&ctx, false).collect();
        items.extend(["web-images", "postgres", "imagery"].map(object));
        let names = |query: &str| -> Vec<_> {
            matches(&items, query)
                .into_iter()
                .map(|i| items[i].name.as_str())
                .collect()
        };
        assert_eq!(names("").len(), Destination::ALL.len());
        assert_eq!(names(" Ima"), ["Images", "imagery", "web-images"]);
        assert_eq!(names("storage"), ["Volumes"]);
        assert_eq!(names("postgers"), ["postgres"]);
        assert!(names("qqq").is_empty());
    }

    #[test]
    fn kubernetes_has_a_unique_workspace_shortcut() {
        let matches: Vec<_> = Destination::ALL
            .into_iter()
            .filter(|destination| {
                destination.shortcut() == egui::KeyboardShortcut::new(Modifiers::COMMAND, Key::Num8)
            })
            .collect();
        assert!(matches.as_slice() == [Destination::Kubernetes]);
    }
}
