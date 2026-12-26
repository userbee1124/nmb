use eframe::egui::{self, Color32};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

mod color_serde {
    use super::*;

    pub fn serialize<S>(color: &Color32, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let [r, g, b, a] = color.to_srgba_unmultiplied();
        [r, g, b, a].serialize(serializer)
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<Color32, D::Error>
    where
        D: Deserializer<'de>,
    {
        let [r, g, b, _a] = <[u8; 4]>::deserialize(deserializer)?;
        Ok(Color32::from_rgb(r, g, b))
    }
}

fn rgb_array(color: Color32) -> [u8; 3] {
    let [r, g, b, _] = color.to_srgba_unmultiplied();
    [r, g, b]
}

fn rgb_color(rgb: [u8; 3]) -> Color32 {
    Color32::from_rgb(rgb[0], rgb[1], rgb[2])
}

/// Настраиваемая тема оформления приложения.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Theme {
    pub name: String,
    #[serde(with = "color_serde")]
    pub bg_primary: Color32,
    #[serde(with = "color_serde")]
    pub bg_secondary: Color32,
    #[serde(with = "color_serde")]
    pub surface: Color32,
    #[serde(with = "color_serde")]
    pub text_primary: Color32,
    #[serde(with = "color_serde")]
    pub text_muted: Color32,
    #[serde(with = "color_serde")]
    pub accent: Color32,
    #[serde(with = "color_serde")]
    pub accent_hover: Color32,
    #[serde(with = "color_serde")]
    pub danger: Color32,
    pub rounding: f32,
    pub spacing: f32,
    pub bottom_bar_bg: [u8; 3],
    pub border_color: [u8; 3],
    pub border_width: f32,
    pub window_rounding: f32,
    pub button_rounding: f32,
    pub item_spacing: f32,
}

/// Промежуточная структура для обратной совместимости со старыми `config.json`.
/// Если `bottom_bar_bg` отсутствует, он наследует `bg_secondary` конкретной темы.
#[derive(Deserialize)]
#[serde(default)]
struct ThemeDe {
    name: String,
    #[serde(with = "color_serde")]
    bg_primary: Color32,
    #[serde(with = "color_serde")]
    bg_secondary: Color32,
    #[serde(with = "color_serde")]
    surface: Color32,
    #[serde(with = "color_serde")]
    text_primary: Color32,
    #[serde(with = "color_serde")]
    text_muted: Color32,
    #[serde(with = "color_serde")]
    accent: Color32,
    #[serde(with = "color_serde")]
    accent_hover: Color32,
    #[serde(with = "color_serde")]
    danger: Color32,
    rounding: f32,
    spacing: f32,
    bottom_bar_bg: Option<[u8; 3]>,
    border_color: Option<[u8; 3]>,
    border_width: Option<f32>,
    window_rounding: Option<f32>,
    button_rounding: Option<f32>,
    item_spacing: Option<f32>,
}

impl Default for ThemeDe {
    fn default() -> Self {
        let theme = Theme::mellow_dark();
        Self {
            name: String::new(),
            bg_primary: theme.bg_primary,
            bg_secondary: theme.bg_secondary,
            surface: theme.surface,
            text_primary: theme.text_primary,
            text_muted: theme.text_muted,
            accent: theme.accent,
            accent_hover: theme.accent_hover,
            danger: theme.danger,
            rounding: theme.rounding,
            spacing: theme.spacing,
            bottom_bar_bg: None,
            border_color: None,
            border_width: None,
            window_rounding: None,
            button_rounding: None,
            item_spacing: None,
        }
    }
}

impl<'de> Deserialize<'de> for Theme {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let raw = ThemeDe::deserialize(deserializer)?;
        let bottom_bar_bg = raw
            .bottom_bar_bg
            .unwrap_or_else(|| rgb_array(raw.bg_secondary));
        let border_color = raw
            .border_color
            .unwrap_or_else(|| rgb_array(mix(raw.bg_primary, raw.text_muted, 0.22)));
        let border_width = raw.border_width.unwrap_or(1.0);
        let window_rounding = raw
            .window_rounding
            .unwrap_or_else(|| (raw.rounding + 2.0).clamp(4.0, 20.0));
        let button_rounding = raw
            .button_rounding
            .unwrap_or_else(|| raw.rounding.clamp(2.0, 16.0));
        let item_spacing = raw.item_spacing.unwrap_or(raw.spacing);
        Ok(Self {
            name: raw.name,
            bg_primary: raw.bg_primary,
            bg_secondary: raw.bg_secondary,
            surface: raw.surface,
            text_primary: raw.text_primary,
            text_muted: raw.text_muted,
            accent: raw.accent,
            accent_hover: raw.accent_hover,
            danger: raw.danger,
            rounding: raw.rounding,
            spacing: raw.spacing,
            bottom_bar_bg,
            border_color,
            border_width,
            window_rounding,
            button_rounding,
            item_spacing,
        })
    }
}

impl Default for Theme {
    fn default() -> Self {
        Self::mellow_dark()
    }
}

impl Theme {
    /// Пресет по умолчанию — тёплый тёмный «Mellow Dark».
    pub fn mellow_dark() -> Self {
        let bg_primary = Color32::from_rgb(0x16, 0x15, 0x1A);
        let bg_secondary = Color32::from_rgb(0x11, 0x10, 0x15);
        let surface = Color32::from_rgb(0x21, 0x1F, 0x26);
        let text_primary = Color32::from_rgb(0xF3, 0xEF, 0xEA);
        let text_muted = Color32::from_rgb(0x9A, 0x94, 0x9F);
        let accent = Color32::from_rgb(0xE0, 0x9A, 0x74);
        let accent_hover = Color32::from_rgb(0xEF, 0xB3, 0x90);
        let danger = Color32::from_rgb(0xE0, 0x6C, 0x75);
        let rounding = 10.0;
        let spacing = 8.0;
        Self {
            name: "Mellow Dark".to_owned(),
            bg_primary,
            bg_secondary,
            surface,
            text_primary,
            text_muted,
            accent,
            accent_hover,
            danger,
            rounding,
            spacing,
            bottom_bar_bg: rgb_array(bg_secondary),
            border_color: rgb_array(mix(bg_primary, text_muted, 0.22)),
            border_width: 1.0,
            window_rounding: (rounding + 2.0).clamp(4.0, 20.0),
            button_rounding: rounding.clamp(2.0, 16.0),
            item_spacing: spacing,
        }
    }

    /// Глубокий синий ночной пресет.
    pub fn midnight() -> Self {
        let bg_primary = Color32::from_rgb(0x0B, 0x12, 0x20);
        let bg_secondary = Color32::from_rgb(0x08, 0x0E, 0x18);
        let surface = Color32::from_rgb(0x15, 0x20, 0x33);
        let text_primary = Color32::from_rgb(0xE8, 0xF0, 0xFB);
        let text_muted = Color32::from_rgb(0x8C, 0xA0, 0xB8);
        let accent = Color32::from_rgb(0x6E, 0xA8, 0xFE);
        let accent_hover = Color32::from_rgb(0x91, 0xBF, 0xFF);
        let danger = Color32::from_rgb(0xF8, 0x71, 0x71);
        let rounding = 10.0;
        let spacing = 8.0;
        Self {
            name: "Midnight".to_owned(),
            bg_primary,
            bg_secondary,
            surface,
            text_primary,
            text_muted,
            accent,
            accent_hover,
            danger,
            rounding,
            spacing,
            bottom_bar_bg: rgb_array(bg_secondary),
            border_color: rgb_array(mix(bg_primary, text_muted, 0.22)),
            border_width: 1.0,
            window_rounding: (rounding + 2.0).clamp(4.0, 20.0),
            button_rounding: rounding.clamp(2.0, 16.0),
            item_spacing: spacing,
        }
    }

    /// Светлая бумажная тема.
    pub fn paper_light() -> Self {
        let bg_primary = Color32::from_rgb(0xF7, 0xF3, 0xEC);
        let bg_secondary = Color32::from_rgb(0xED, 0xE6, 0xDA);
        let surface = Color32::from_rgb(0xFF, 0xFD, 0xF9);
        let text_primary = Color32::from_rgb(0x2B, 0x26, 0x22);
        let text_muted = Color32::from_rgb(0x7A, 0x70, 0x67);
        let accent = Color32::from_rgb(0xC9, 0x6F, 0x4A);
        let accent_hover = Color32::from_rgb(0xDC, 0x8A, 0x63);
        let danger = Color32::from_rgb(0xC9, 0x4B, 0x4B);
        let rounding = 12.0;
        let spacing = 10.0;
        Self {
            name: "Paper Light".to_owned(),
            bg_primary,
            bg_secondary,
            surface,
            text_primary,
            text_muted,
            accent,
            accent_hover,
            danger,
            rounding,
            spacing,
            bottom_bar_bg: rgb_array(bg_secondary),
            border_color: rgb_array(mix(bg_primary, text_muted, 0.22)),
            border_width: 1.0,
            window_rounding: (rounding + 2.0).clamp(4.0, 20.0),
            button_rounding: rounding.clamp(2.0, 16.0),
            item_spacing: spacing,
        }
    }

    /// Спокойный лесной зелёный пресет.
    pub fn forest() -> Self {
        let bg_primary = Color32::from_rgb(0x0F, 0x1A, 0x16);
        let bg_secondary = Color32::from_rgb(0x0A, 0x13, 0x0F);
        let surface = Color32::from_rgb(0x17, 0x27, 0x20);
        let text_primary = Color32::from_rgb(0xEA, 0xF2, 0xEC);
        let text_muted = Color32::from_rgb(0x8F, 0xA8, 0x9A);
        let accent = Color32::from_rgb(0x5F, 0xBF, 0x8A);
        let accent_hover = Color32::from_rgb(0x7F, 0xD4, 0xA3);
        let danger = Color32::from_rgb(0xE0, 0x6C, 0x75);
        let rounding = 10.0;
        let spacing = 8.0;
        Self {
            name: "Forest".to_owned(),
            bg_primary,
            bg_secondary,
            surface,
            text_primary,
            text_muted,
            accent,
            accent_hover,
            danger,
            rounding,
            spacing,
            bottom_bar_bg: rgb_array(bg_secondary),
            border_color: rgb_array(mix(bg_primary, text_muted, 0.22)),
            border_width: 1.0,
            window_rounding: (rounding + 2.0).clamp(4.0, 20.0),
            button_rounding: rounding.clamp(2.0, 16.0),
            item_spacing: spacing,
        }
    }

    /// Встроенные пресеты для экрана настроек.
    pub fn presets() -> [(&'static str, Theme); 4] {
        [
            ("Mellow Dark", Self::mellow_dark()),
            ("Midnight", Self::midnight()),
            ("Paper Light", Self::paper_light()),
            ("Forest", Self::forest()),
        ]
    }

    /// Сравнивает палитру и геометрию тем, не учитывая имя.
    pub fn same_palette(&self, other: &Self) -> bool {
        self.bg_primary == other.bg_primary
            && self.bg_secondary == other.bg_secondary
            && self.surface == other.surface
            && self.text_primary == other.text_primary
            && self.text_muted == other.text_muted
            && self.accent == other.accent
            && self.accent_hover == other.accent_hover
            && self.danger == other.danger
            && self.rounding == other.rounding
            && self.spacing == other.spacing
            && self.bottom_bar_bg == other.bottom_bar_bg
            && self.border_color == other.border_color
            && self.border_width == other.border_width
            && self.window_rounding == other.window_rounding
            && self.button_rounding == other.button_rounding
            && self.item_spacing == other.item_spacing
    }

    /// Отображаемое имя темы. Пустое имя определяется по совпадению с пресетом
    /// (совместимость со старыми сохранениями) либо становится «Custom».
    pub fn name(&self) -> &str {
        let trimmed = self.name.trim();
        if let Some((preset_name, _)) = Self::presets()
            .iter()
            .find(|(_, preset)| self.same_palette(preset))
        {
            if trimmed.is_empty() || trimmed == *preset_name {
                return preset_name;
            }
            return trimmed;
        }
        if trimmed.is_empty()
            || Self::presets()
                .iter()
                .any(|(preset_name, _)| *preset_name == trimmed)
        {
            "Custom"
        } else {
            trimmed
        }
    }

    pub fn sanitize(&mut self) {
        if !self.rounding.is_finite() {
            self.rounding = 10.0;
        }
        self.rounding = self.rounding.clamp(0.0, 16.0);
        if !self.spacing.is_finite() {
            self.spacing = 8.0;
        }
        self.spacing = self.spacing.clamp(2.0, 16.0);
        if !self.border_width.is_finite() {
            self.border_width = 1.0;
        }
        self.border_width = self.border_width.clamp(0.0, 2.0);
        if !self.window_rounding.is_finite() {
            self.window_rounding = 12.0;
        }
        self.window_rounding = self.window_rounding.clamp(0.0, 24.0);
        if !self.button_rounding.is_finite() {
            self.button_rounding = 10.0;
        }
        self.button_rounding = self.button_rounding.clamp(0.0, 20.0);
        if !self.item_spacing.is_finite() {
            self.item_spacing = 8.0;
        }
        self.item_spacing = self.item_spacing.clamp(2.0, 16.0);
        let trimmed = self.name.trim().to_owned();
        if trimmed.is_empty() {
            self.name = Self::presets()
                .iter()
                .find(|(_, preset)| self.same_palette(preset))
                .map(|(preset_name, _)| (*preset_name).to_owned())
                .unwrap_or_else(|| "Custom".to_owned());
        } else {
            self.name = trimmed;
        }
    }

    pub fn hover(&self) -> Color32 {
        let amount = if self.is_light() { 0.08 } else { 0.12 };
        mix(self.surface, self.text_primary, amount)
    }

    pub fn active(&self) -> Color32 {
        let amount = if self.is_light() { 0.16 } else { 0.22 };
        mix(self.bg_secondary, self.accent, amount)
    }

    pub fn track(&self) -> Color32 {
        mix(self.surface, self.text_muted, 0.24)
    }

    pub fn bottom_bar(&self) -> Color32 {
        rgb_color(self.bottom_bar_bg)
    }

    pub fn border(&self) -> Color32 {
        rgb_color(self.border_color)
    }

    pub fn border_stroke(&self) -> egui::Stroke {
        egui::Stroke::new(self.border_width, self.border())
    }

    pub fn radius_sm(&self) -> f32 {
        self.button_rounding.clamp(0.0, 20.0)
    }

    pub fn radius_md(&self) -> f32 {
        self.window_rounding.clamp(0.0, 24.0)
    }

    pub fn radius_pill(&self) -> f32 {
        999.0
    }

    /// Жёсткий токен геометрии для sharp-панелей (по умолчанию 0px).
    pub fn radius_sharp(&self) -> f32 {
        0.0
    }

    fn is_light(&self) -> bool {
        let [r, g, b, _] = self.bg_primary.to_srgba_unmultiplied();
        (r as u16 + g as u16 + b as u16) > 380
    }

    /// Применяет тему к egui: палитра, скругления, отступы и мягкие поверхности.
    pub fn apply(&self, ctx: &egui::Context) {
        apply_theme(ctx, self);
    }

    /// Делает виджеты текущего `Ui` острыми (без скруглений) — для строгих экранов вроде Settings.
    pub fn apply_sharp(&self, ui: &mut egui::Ui) {
        let visuals = ui.visuals_mut();
        visuals.window_rounding = egui::Rounding::ZERO;
        visuals.menu_rounding = egui::Rounding::ZERO;
        visuals.widgets.noninteractive.rounding = egui::Rounding::ZERO;
        visuals.widgets.inactive.rounding = egui::Rounding::ZERO;
        visuals.widgets.hovered.rounding = egui::Rounding::ZERO;
        visuals.widgets.active.rounding = egui::Rounding::ZERO;
        visuals.widgets.open.rounding = egui::Rounding::ZERO;
    }
}

/// Применяет тему к `egui::Context` мгновенно, обновляя `Visuals` и `Style`.
pub fn apply_theme(ctx: &egui::Context, theme: &Theme) {
    let mut visuals = if theme.is_light() {
        egui::Visuals::light()
    } else {
        egui::Visuals::dark()
    };

    let none = egui::Stroke::NONE;
    let border = theme.border_stroke();
    visuals.override_text_color = Some(theme.text_primary);
    visuals.panel_fill = theme.bg_primary;
    visuals.window_fill = theme.bg_secondary;
    visuals.extreme_bg_color = theme.bg_secondary;
    visuals.faint_bg_color = theme.surface;
    visuals.window_stroke = if theme.border_width > 0.0 { border } else { none };
    visuals.window_rounding = egui::Rounding::same(theme.radius_md());
    visuals.menu_rounding = egui::Rounding::same(theme.radius_md());
    visuals.popup_shadow = egui::epaint::Shadow {
        offset: egui::vec2(0.0, 4.0),
        blur: 16.0,
        spread: 0.0,
        color: Color32::from_black_alpha(70),
    };
    visuals.selection.bg_fill = theme.accent;
    visuals.selection.stroke = egui::Stroke::new(1.0_f32, theme.text_primary);
    visuals.hyperlink_color = theme.accent;
    visuals.slider_trailing_fill = true;
    visuals.error_fg_color = theme.danger;
    visuals.warn_fg_color = theme.accent;

    visuals.widgets.noninteractive.bg_fill = theme.bg_primary;
    visuals.widgets.noninteractive.weak_bg_fill = theme.bg_primary;
    visuals.widgets.noninteractive.bg_stroke = if theme.border_width > 0.0 {
        border
    } else {
        none
    };
    visuals.widgets.noninteractive.fg_stroke =
        egui::Stroke::new(1.0_f32, theme.text_muted);
    visuals.widgets.noninteractive.rounding = egui::Rounding::same(theme.radius_sm());

    visuals.widgets.inactive.bg_fill = theme.track();
    visuals.widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
    visuals.widgets.inactive.bg_stroke = border;
    visuals.widgets.inactive.fg_stroke =
        egui::Stroke::new(1.0_f32, theme.text_primary);
    visuals.widgets.inactive.rounding = egui::Rounding::same(theme.radius_sm());

    visuals.widgets.hovered.bg_fill = theme.accent_hover;
    visuals.widgets.hovered.weak_bg_fill = theme.hover();
    visuals.widgets.hovered.bg_stroke = border;
    visuals.widgets.hovered.fg_stroke =
        egui::Stroke::new(1.0_f32, theme.text_primary);
    visuals.widgets.hovered.rounding = egui::Rounding::same(theme.radius_sm());

    visuals.widgets.active.bg_fill = theme.accent;
    visuals.widgets.active.weak_bg_fill = theme.active();
    visuals.widgets.active.bg_stroke = border;
    visuals.widgets.active.fg_stroke =
        egui::Stroke::new(1.0_f32, theme.text_primary);
    visuals.widgets.active.rounding = egui::Rounding::same(theme.radius_sm());

    visuals.widgets.open.bg_fill = theme.surface;
    visuals.widgets.open.weak_bg_fill = theme.surface;
    visuals.widgets.open.bg_stroke = border;
    visuals.widgets.open.fg_stroke =
        egui::Stroke::new(1.0_f32, theme.text_primary);
    visuals.widgets.open.rounding = egui::Rounding::same(theme.radius_sm());

    ctx.set_visuals(visuals);
    ctx.style_mut(|style| {
        style.spacing.item_spacing = egui::vec2(theme.item_spacing, theme.item_spacing);
        style.spacing.button_padding = egui::vec2(
            (theme.spacing * 1.25).max(8.0),
            (theme.spacing * 0.65).max(4.0),
        );
        style.spacing.interact_size =
            egui::vec2(18.0 + theme.spacing, 18.0 + theme.spacing);
        style.spacing.slider_width = 120.0;
        style.spacing.slider_rail_height = 4.0;
    });
}

fn mix(a: Color32, b: Color32, amount: f32) -> Color32 {
    let [ar, ag, ab, _] = a.to_srgba_unmultiplied();
    let [br, bg, bb, _] = b.to_srgba_unmultiplied();
    let t = amount.clamp(0.0, 1.0);
    let lerp = |x: u8, y: u8| -> u8 { (x as f32 + (y as f32 - x as f32) * t).round() as u8 };
    Color32::from_rgb(lerp(ar, br), lerp(ag, bg), lerp(ab, bb))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn theme_json_roundtrip_and_sanitize() {
        let mut theme = Theme::forest();
        let json = serde_json::to_string(&theme).unwrap();
        let loaded: Theme = serde_json::from_str(&json).unwrap();
        assert_eq!(loaded, theme);
        assert_eq!(loaded.name(), "Forest");
        assert_eq!(loaded.bottom_bar_bg, rgb_array(loaded.bg_secondary));
        assert_eq!(loaded.border_width, 1.0);
        assert_eq!(loaded.window_rounding, 12.0);
        assert_eq!(loaded.button_rounding, 10.0);
        assert_eq!(loaded.item_spacing, 8.0);

        theme.rounding = f32::NAN;
        theme.spacing = 999.0;
        theme.border_width = 99.0;
        theme.window_rounding = f32::NAN;
        theme.button_rounding = -4.0;
        theme.item_spacing = 0.0;
        theme.sanitize();
        assert_eq!(theme.rounding, 10.0);
        assert_eq!(theme.spacing, 16.0);
        assert_eq!(theme.border_width, 2.0);
        assert_eq!(theme.window_rounding, 12.0);
        assert_eq!(theme.button_rounding, 0.0);
        assert_eq!(theme.item_spacing, 2.0);
    }

    #[test]
    fn legacy_theme_without_name_uses_preset_name() {
        let legacy = r#"{
            "bg_primary": [11, 18, 32, 255],
            "bg_secondary": [8, 14, 24, 255],
            "surface": [21, 32, 51, 255],
            "text_primary": [232, 240, 251, 255],
            "text_muted": [140, 160, 184, 255],
            "accent": [110, 168, 254, 255],
            "accent_hover": [145, 191, 255, 255],
            "danger": [248, 113, 113, 255],
            "rounding": 10.0,
            "spacing": 8.0
        }"#;
        let mut loaded: Theme = serde_json::from_str(legacy).unwrap();
        assert_eq!(loaded.name, "");
        assert_eq!(loaded.bottom_bar_bg, [8, 14, 24]);
        assert_eq!(loaded.border_width, 1.0);
        assert_eq!(loaded.window_rounding, 12.0);
        assert_eq!(loaded.button_rounding, 10.0);
        assert_eq!(loaded.item_spacing, 8.0);
        loaded.sanitize();
        assert_eq!(loaded.name(), "Midnight");
    }

    #[test]
    fn apply_theme_updates_visuals_instantly() {
        let ctx = egui::Context::default();
        let theme = Theme::paper_light();
        apply_theme(&ctx, &theme);
        assert_eq!(ctx.style().visuals.panel_fill, theme.bg_primary);
        assert_eq!(
            ctx.style().spacing.item_spacing,
            egui::vec2(theme.item_spacing, theme.item_spacing)
        );
        assert_eq!(
            ctx.style().visuals.window_rounding,
            egui::Rounding::same(theme.radius_md())
        );
    }

    #[test]
    fn custom_theme_is_detected() {
        let mut theme = Theme::midnight();
        assert_eq!(theme.name(), "Midnight");
        theme.accent = Color32::from_rgb(1, 2, 3);
        assert_eq!(theme.name(), "Custom");
    }
}
