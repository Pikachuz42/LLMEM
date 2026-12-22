//! Appearance and responsive navigation shared by all five desktop destinations.
use super::{config, egui, App, Tab};
use egui::{pos2, vec2, Align2, Color32 as Color, Context, FontId, Id, Rect, RichText, Stroke, Ui};

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Appearance {
    #[default]
    Dark,
    Light,
    System,
}

impl Appearance {
    fn label(self) -> &'static str {
        match self {
            Self::Dark => "Dark",
            Self::Light => "Light",
            Self::System => "System",
        }
    }

    pub fn load() -> Self {
        match std::fs::read_to_string(config::state_dir().join("desktop-theme")).as_deref() {
            Ok("Light") => Self::Light,
            Ok("System") => Self::System,
            _ => Self::Dark,
        }
    }

    pub fn save(self) {
        let dir = config::state_dir();
        if std::fs::create_dir_all(&dir).is_ok() {
            let _ = std::fs::write(dir.join("desktop-theme"), self.label());
        }
    }

    pub fn apply(self, ctx: &Context) {
        ctx.set_theme(match self {
            Self::Dark => egui::ThemePreference::Dark,
            Self::Light => egui::ThemePreference::Light,
            Self::System => egui::ThemePreference::System,
        });
    }
}

#[derive(Clone, Copy)]
pub(super) struct Palette {
    pub ground: Color,
    rail: Color,
    pub panel: Color,
    pub text: Color,
    pub muted: Color,
    pub edge: Color,
    pub action: Color,
    pub on_action: Color,
    pub ready: Color,
    pub warning: Color,
    pub danger: Color,
    pub field: Color,
    pub focus: Color,
    selected: Color,
}

fn rgb(hex: u32) -> Color {
    Color::from_rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

impl Palette {
    pub fn of(ui: &Ui) -> Self {
        Self::new(ui.visuals().dark_mode)
    }

    fn new(dark: bool) -> Self {
        if dark {
            Self {
                ground: rgb(0x111b27),
                rail: rgb(0x162739),
                panel: rgb(0x1c3042),
                text: rgb(0xeff6ff),
                muted: rgb(0xb0c3d5),
                edge: rgb(0x35495e),
                action: rgb(0x87befb),
                on_action: rgb(0x0a2138),
                ready: rgb(0x73dfbb),
                warning: rgb(0xffd28c),
                danger: rgb(0xffa99a),
                field: rgb(0x0d1721),
                focus: rgb(0x9ccbff),
                selected: rgb(0x294966),
            }
        } else {
            Self {
                ground: rgb(0xf1f6fc),
                rail: rgb(0xdce9f7),
                panel: rgb(0xe5eff9),
                text: rgb(0x132b42),
                muted: rgb(0x405a72),
                edge: rgb(0x9bb2c9),
                action: rgb(0x205b99),
                on_action: rgb(0xffffff),
                ready: rgb(0x126349),
                warning: rgb(0x805114),
                danger: rgb(0x9c352c),
                field: rgb(0xfbfdff),
                focus: rgb(0x205b99),
                selected: rgb(0xc0d9f1),
            }
        }
    }

    pub fn focus_ring(self, ui: &Ui, response: &egui::Response) {
        if response.has_focus() {
            ui.painter().rect_stroke(
                response.rect.expand(2.0),
                6,
                Stroke::new(2.0_f32, self.focus),
                egui::StrokeKind::Outside,
            );
        }
    }
}

pub(super) fn install(ctx: &Context) {
    let mut fonts = egui::FontDefinitions::default();
    for (name, is_bold) in [("system-regular", false), ("system-bold", true)] {
        if let Some(data) = system_font(is_bold) {
            fonts
                .font_data
                .insert(name.into(), egui::FontData::from_owned(data).into());
            if !is_bold {
                fonts
                    .families
                    .entry(egui::FontFamily::Proportional)
                    .or_default()
                    .insert(0, name.into());
            }
        }
    }
    let mut heading = fonts.families[&egui::FontFamily::Proportional].clone();
    if fonts.font_data.contains_key("system-bold") {
        heading.insert(0, "system-bold".into());
    }
    fonts.families.insert(heading_family(), heading);
    ctx.set_fonts(fonts);
    for theme in [egui::Theme::Dark, egui::Theme::Light] {
        let dark = theme == egui::Theme::Dark;
        let p = Palette::new(dark);
        let mut style = (*ctx.style_of(theme)).clone();
        style
            .text_styles
            .insert(egui::TextStyle::Body, FontId::proportional(15.0));
        style
            .text_styles
            .insert(egui::TextStyle::Button, FontId::proportional(15.0));
        style
            .text_styles
            .insert(egui::TextStyle::Small, FontId::proportional(13.0));
        style
            .text_styles
            .insert(egui::TextStyle::Monospace, FontId::monospace(15.0));
        style.text_styles.insert(
            egui::TextStyle::Heading,
            FontId::new(23.0, heading_family()),
        );
        style.spacing.item_spacing = vec2(8.0, 6.0);
        style.spacing.button_padding = vec2(12.0, 6.0);
        style.spacing.interact_size.y = 33.0;
        style.interaction.selectable_labels = false;
        let v = &mut style.visuals;
        v.dark_mode = dark;
        v.panel_fill = p.ground;
        v.window_fill = p.rail;
        v.extreme_bg_color = p.field;
        v.text_edit_bg_color = Some(p.field);
        v.faint_bg_color = p.panel;
        v.weak_text_color = Some(p.muted);
        v.error_fg_color = p.danger;
        v.warn_fg_color = p.warning;
        v.hyperlink_color = p.action;
        v.selection = egui::style::Selection {
            bg_fill: p.selected,
            stroke: Stroke::new(2.0_f32, p.text),
        };
        for widget in [
            &mut v.widgets.noninteractive,
            &mut v.widgets.inactive,
            &mut v.widgets.hovered,
            &mut v.widgets.active,
            &mut v.widgets.open,
        ] {
            widget.bg_fill = p.panel;
            widget.weak_bg_fill = p.panel;
            widget.fg_stroke.color = p.text;
            widget.bg_stroke = Stroke::new(1.0_f32, p.edge);
            widget.corner_radius = 5.into();
            widget.expansion = 0.0;
        }
        v.widgets.hovered.weak_bg_fill = p.selected;
        v.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, p.focus);
        v.widgets.active.bg_stroke = Stroke::new(2.0_f32, p.focus);
        v.widgets.open.bg_stroke = Stroke::new(2.0_f32, p.focus);
        ctx.set_style_of(theme, style);
    }
    ctx.options_mut(|options| options.fallback_theme = egui::Theme::Dark);
}

fn system_font(bold: bool) -> Option<Vec<u8>> {
    #[cfg(windows)]
    let path = std::path::PathBuf::from(std::env::var_os("WINDIR")?)
        .join("Fonts")
        .join(if bold { "segoeuib.ttf" } else { "segoeui.ttf" });
    #[cfg(not(windows))]
    let path = {
        let query = if bold {
            "system-ui:style=Bold"
        } else {
            "system-ui"
        };
        let bytes = std::process::Command::new("fc-match")
            .args(["-f", "%{file}", query])
            .output()
            .ok()?
            .stdout;
        std::path::PathBuf::from(String::from_utf8(bytes).ok()?)
    };
    std::fs::read(path).ok()
}

fn heading_family() -> egui::FontFamily {
    egui::FontFamily::Name("system-heading".into())
}

pub(super) fn heading(text: impl Into<String>, size: f32) -> RichText {
    RichText::new(text).font(FontId::new(size, heading_family()))
}

pub(super) fn one_line(ui: &mut Ui, text: RichText, full: &str) {
    ui.add(egui::Label::new(text).truncate())
        .on_hover_text(full);
}

pub(super) fn reveal_focus(response: &egui::Response) {
    if response.gained_focus() {
        response.scroll_to_me(None);
    }
}

pub(super) fn selectable_note(ui: &mut Ui, id: impl std::hash::Hash, mut text: &str, color: Color) {
    let response = ui.add(
        egui::TextEdit::multiline(&mut text)
            .id_salt(id)
            .frame(false)
            .desired_rows(1)
            .desired_width(ui.available_width())
            .margin(egui::Margin::ZERO)
            .text_color(color),
    );
    Palette::of(ui).focus_ring(ui, &response);
    reveal_focus(&response);
}

/// A selectable path must not become a paragraph in a fixed-width header.
pub(super) fn path_line(ui: &mut Ui, id: Id, mut path: &str) -> egui::Response {
    let response = ui.add(
        egui::TextEdit::singleline(&mut path)
            .id(id)
            .font(egui::TextStyle::Monospace)
            .margin(egui::Margin::symmetric(5, 2))
            .desired_width((ui.available_width() - 12.0).max(0.0)),
    );
    Palette::of(ui).focus_ring(ui, &response);
    reveal_focus(&response);
    response
}

const TABS: [Tab; 5] = [
    Tab::Dashboard,
    Tab::Engine,
    Tab::Models,
    Tab::Settings,
    Tab::Logs,
];

impl Tab {
    fn label(self) -> &'static str {
        match self {
            Self::Dashboard => "Dashboard",
            Self::Engine => "Engine",
            Self::Models => "Models",
            Self::Settings => "Settings",
            Self::Logs => "Logs",
        }
    }
}

pub(super) fn is_narrow(ctx: &Context) -> bool {
    ctx.screen_rect().width() < 720.0
}

#[derive(Default)]
pub(super) struct NavFocus {
    narrow: bool,
    displaced: Option<Tab>,
    menu_choice: Option<Tab>,
}

fn nav_id(tab: Tab) -> Id {
    Id::new(("sidebar", tab))
}
fn menu_id(tab: Tab) -> Id {
    Id::new(("destination-menu-item", tab))
}
fn trigger_id() -> Id {
    Id::new("destination-menu")
}

impl App {
    pub(super) fn draw_navigation(&mut self, ctx: &Context) {
        let narrow = is_narrow(ctx);
        let p = Palette::new(ctx.style().visuals.dark_mode);
        let frame = egui::Frame::new()
            .fill(p.rail)
            .stroke(Stroke::new(1.0_f32, p.edge));
        let focus = ctx.memory(|m| m.focused());
        if narrow != self.nav_focus.narrow {
            self.nav_focus.menu_choice = None;
            if narrow {
                self.nav_focus.displaced = TABS.into_iter().find(|tab| Some(nav_id(*tab)) == focus);
                if self.nav_focus.displaced.is_some() {
                    ctx.memory_mut(|m| m.request_focus(trigger_id()));
                }
            } else if focus == Some(trigger_id())
                || TABS.into_iter().any(|t| focus == Some(menu_id(t)))
            {
                ctx.memory_mut(|m| {
                    m.request_focus(nav_id(self.nav_focus.displaced.take().unwrap_or(self.tab)))
                });
            }
            self.nav_focus.narrow = narrow;
        }
        if narrow {
            egui::TopBottomPanel::top("narrow-rail")
                .frame(frame.inner_margin(egui::Margin::symmetric(24, 9)))
                .show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        brand(ui, p);
                        if self.cfg_exists && self.cfg_error.is_none() {
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| self.draw_menu(ui, p),
                            );
                        }
                    });
                });
        } else {
            egui::SidePanel::left("left-rail")
                .resizable(false)
                .exact_width(162.0)
                .frame(frame.inner_margin(egui::Margin::symmetric(12, 18)))
                .show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        ui.add_space(8.0);
                        brand(ui, p);
                    });
                    ui.add_space(16.0);
                    if !self.cfg_exists || self.cfg_error.is_some() {
                        return;
                    }
                    for tab in TABS {
                        if nav_row(
                            ui,
                            p,
                            nav_id(tab),
                            tab,
                            self.tab == tab,
                            ui.available_width(),
                            false,
                        )
                        .clicked()
                        {
                            self.tab = tab;
                        }
                    }
                });
        }
    }

    fn draw_menu(&mut self, ui: &mut Ui, p: Palette) {
        let trigger = nav_row(ui, p, trigger_id(), self.tab, false, 140.0, true);
        let mut choice = self.nav_focus.menu_choice;
        let activate =
            ui.input(|i| i.key_pressed(egui::Key::Enter) || i.key_pressed(egui::Key::Space));
        let mut chosen = None;
        if choice.is_some() && activate {
            chosen = choice;
            choice = None;
        } else if trigger.clicked() {
            choice = choice.is_none().then_some(self.tab);
        }
        if choice.is_some() && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            choice = None;
            trigger.request_focus();
        }
        if let Some(current) = choice {
            let direction = ui.input(|i| {
                if i.key_pressed(egui::Key::Tab) {
                    if i.modifiers.shift {
                        -1
                    } else {
                        1
                    }
                } else if i.key_pressed(egui::Key::ArrowDown) {
                    1
                } else if i.key_pressed(egui::Key::ArrowUp) {
                    -1
                } else {
                    0
                }
            });
            let index = TABS.iter().position(|t| *t == current).unwrap();
            let next = (index as isize + direction).rem_euclid(TABS.len() as isize) as usize;
            let target = TABS[next];
            choice = Some(target);
            let mut open = true;
            egui::Popup::menu(&trigger)
                .open_bool(&mut open)
                .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                .show(|ui| {
                    for tab in TABS {
                        let r = nav_row(ui, p, menu_id(tab), tab, self.tab == tab, 142.0, false);
                        if tab == target {
                            // Keep menu movement local instead of also running egui's
                            // directional focus search across the page behind the popup.
                            ui.memory_mut(|m| {
                                if !m.has_focus(r.id) {
                                    m.request_focus(r.id);
                                }
                                m.set_focus_lock_filter(
                                    r.id,
                                    egui::EventFilter {
                                        vertical_arrows: true,
                                        tab: true,
                                        escape: true,
                                        ..Default::default()
                                    },
                                )
                            });
                            p.focus_ring(ui, &r);
                        }
                        if r.clicked() {
                            chosen = Some(tab);
                        }
                    }
                });
            if !open {
                choice = None;
            }
        }
        if let Some(tab) = chosen {
            self.tab = tab;
            self.nav_focus.displaced = Some(tab);
            choice = None;
            trigger.request_focus();
        }
        self.nav_focus.menu_choice = choice;
    }

    pub(super) fn draw_appearance(&mut self, ui: &mut Ui) {
        let previous = self.appearance;
        ui.horizontal_wrapped(|ui| {
            ui.label("Appearance");
            for value in [Appearance::Dark, Appearance::Light, Appearance::System] {
                let r = ui.selectable_value(&mut self.appearance, value, value.label());
                Palette::of(ui).focus_ring(ui, &r);
            }
        });
        if previous != self.appearance {
            self.appearance.apply(ui.ctx());
            ui.ctx().request_repaint();
        }
    }
}

fn brand(ui: &mut Ui, p: Palette) {
    let (_, rect) = ui.allocate_space(vec2(19.0, 22.0));
    for y in [0.0, 8.0] {
        for x in [0.0, 8.0] {
            let tile =
                Rect::from_min_size(rect.left_top() + vec2(2.0 + x, 4.0 + y), vec2(5.0, 5.0));
            ui.painter().rect_stroke(
                tile,
                1,
                Stroke::new(1.3_f32, p.action),
                egui::StrokeKind::Inside,
            );
        }
    }
    ui.label(heading("LLMEM", 19.0));
}

fn nav_row(
    ui: &mut Ui,
    p: Palette,
    id: Id,
    tab: Tab,
    selected: bool,
    width: f32,
    trigger: bool,
) -> egui::Response {
    let (_, rect) = ui.allocate_space(vec2(width, 36.0));
    let r = ui.interact(rect, id, egui::Sense::click());
    let label = tab.label();
    r.widget_info(|| {
        if trigger {
            egui::WidgetInfo::labeled(
                egui::WidgetType::Button,
                true,
                format!("{label}, navigation menu"),
            )
        } else {
            egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, true, selected, label)
        }
    });
    if selected || r.hovered() || trigger {
        ui.painter().rect(
            rect,
            5,
            if selected || r.hovered() {
                p.selected
            } else {
                p.panel
            },
            Stroke::new(1.0_f32, p.edge),
            egui::StrokeKind::Inside,
        );
    }
    let icon_x = if trigger {
        rect.right() - 23.0
    } else {
        rect.left() + 11.0
    };
    nav_icon(
        ui,
        pos2(icon_x, rect.center().y - 7.0),
        p.action,
        (!trigger).then_some(tab),
    );
    ui.painter().text(
        pos2(
            rect.left() + if trigger { 12.0 } else { 34.0 },
            rect.center().y,
        ),
        Align2::LEFT_CENTER,
        label,
        FontId::proportional(15.0),
        if selected || trigger { p.text } else { p.muted },
    );
    p.focus_ring(ui, &r);
    r
}

fn nav_icon(ui: &Ui, at: egui::Pos2, color: Color, tab: Option<Tab>) {
    let s = Stroke::new(1.25_f32, color);
    let line = |points: &[(f32, f32)]| {
        ui.painter().add(egui::Shape::line(
            points.iter().map(|&(x, y)| at + vec2(x, y)).collect(),
            s,
        ));
    };
    let box_at = |x, y, w, h| {
        ui.painter().rect_stroke(
            Rect::from_min_size(at + vec2(x, y), vec2(w, h)),
            1,
            s,
            egui::StrokeKind::Inside,
        );
    };
    match tab {
        Some(Tab::Dashboard) => {
            box_at(0.0, 1.0, 15.0, 12.0);
            line(&[(0.5, 5.0), (14.5, 5.0)]);
            line(&[(5.0, 5.0), (5.0, 13.0)]);
        }
        Some(Tab::Engine) => {
            box_at(2.0, 2.0, 11.0, 11.0);
            box_at(5.0, 5.0, 5.0, 5.0);
        }
        Some(Tab::Models) => {
            line(&[(0.0, 4.0), (7.5, 0.5), (15.0, 4.0), (7.5, 7.5), (0.0, 4.0)]);
            line(&[(0.0, 8.0), (7.5, 11.5), (15.0, 8.0)]);
        }
        Some(Tab::Settings) => {
            line(&[(0.5, 4.0), (14.5, 4.0)]);
            line(&[(0.5, 11.0), (14.5, 11.0)]);
            line(&[(5.0, 1.0), (5.0, 7.0)]);
            line(&[(10.0, 8.0), (10.0, 14.0)]);
        }
        Some(Tab::Logs) => {
            box_at(2.0, 0.0, 11.0, 14.0);
            line(&[(5.0, 5.0), (10.0, 5.0)]);
            line(&[(5.0, 9.0), (10.0, 9.0)]);
        }
        None => {
            for y in [3.0, 7.0, 11.0] {
                line(&[(0.0, y), (12.0, y)]);
            }
        }
    }
}
