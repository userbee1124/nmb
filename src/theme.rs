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

/// Настраиваемая тема оформления приложения.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Theme {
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
}

impl Default for Theme {
    fn default() -> Self {
        Self::mellow_dark()
    }
}

impl Theme {
    /// Пресет по умолчанию — тёплый тёмный «Mellow Dark».
    pub fn mellow_dark() -> Self {
        Self {
            bg_primary: Color32::from_rgb(0x16, 0x15, 0x1A),
            bg_secondary: Color32::from_rgb(0x11, 0x10, 0x15),
            surface: Color32::from_rgb(0x21, 0x1F, 0x26),
            text_primary: Color32::from_rgb(0xF3, 0xEF, 0xEA),
            text_muted: Color32::from_rgb(0x9A, 0x94, 0x9F),
            accent: Color32::from_rgb(0xE0, 0x9A, 0x74),
            accent_hover: Color32::from_rgb(0xEF, 0xB3, 0x90),
            danger: Color32::from_rgb(0xE0, 0x6C, 0x75),
            rounding: 10.0,
            spacing: 8.0,
        }
    }

    /// Глубокий синий ночной пресет.
    pub fn midnight() -> Self {
        Self {
            bg_primary: Color32::from_rgb(0x0B, 0x12, 0x20),
            bg_secondary: Color32::from_rgb(0x08, 0x0E, 0x18),
            surface: Color32::from_rgb(0x15, 0x20, 0x33),
            text_primary: Color32::from_rgb(0xE8, 0xF0, 0xFB),
            text_muted: Color32::from_rgb(0x8C, 0xA0, 0xB8),
            accent: Color32::from_rgb(0x6E, 0xA8, 0xFE),
            accent_hover: Color32::from_rgb(0x91, 0xBF, 0xFF),
            danger: Color32::from_rgb(0xF8, 0x71, 0x71),
            rounding: 10.0,
            spacing: 8.0,
        }
    }

    /// Светлая бумажная тема.
    pub fn paper_light() -> Self {
        Self {
            bg_primary: Color32::from_rgb(0xF7, 0xF3, 0xEC),
            bg_secondary: Color32::from_rgb(0xED, 0xE6, 0xDA),
            surface: Color32::from_rgb(0xFF, 0xFD, 0xF9),
            text_primary: Color32::from_rgb(0x2B, 0x26, 0x22),
            text_muted: Color32::from_rgb(0x7A, 0x70, 0x67),
            accent: Color32::from_rgb(0xC9, 0x6F, 0x4A),
            accent_hover: Color32::from_rgb(0xDC, 0x8A, 0x63),
            danger: Color32::from_rgb(0xC9, 0x4B, 0x4B),
            rounding: 12.0,
            spacing: 10.0,
        }
    }

    /// Спокойный лесной зелёный пресет.
    pub fn forest() -> Self {
        Self {
            bg_primary: Color32::from_rgb(0x0F, 0x1A, 0x16),
            bg_secondary: Color32::from_rgb(0x0A, 0x13, 0x0F),
            surface: Color32::from_rgb(0x17, 0x27, 0x20),
            text_primary: Color32::from_rgb(0xEA, 0xF2, 0xEC),
            text_muted: Color32::from_rgb(0x8F, 0xA8, 0x9A),
            accent: Color32::from_rgb(0x5F, 0xBF, 0x8A),
            accent_hover: Color32::from_rgb(0x7F, 0xD4, 0xA3),
            danger: Color32::from_rgb(0xE0, 0x6C, 0x75),
            rounding: 10.0,
            spacing: 8.0,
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

    pub fn name(&self) -> &'static str {
        Self::presets()
            .iter()
            .find(|(_, preset)| preset == self)
            .map(|(name, _)| *name)
            .unwrap_or("Custom")
    }

    pub fn sanitize(&mut self) {
        if !self.rounding.is_finite() {
            self.rounding = 10.0;
        }
        self.rounding = self.rounding.clamp(0.0, 24.0);
        if !self.spacing.is_finite() {
            self.spacing = 8.0;
        }
        self.spacing = self.spacing.clamp(0.0, 24.0);
    }

    pub fn hover(&self) -> Color32 {
        let amount = if self.is_light() { 0.08 } else { 0.12 };
        mix(self.surface, self.text_primary, amount)
    }

    pub fn active(&self) -> Color32 {
        let amount = if self.is_light() { 0.16 } else { 0.22 };
        mix(self.bg_secondary, self.accent, amount)
    }

    pub fn separator(&self) -> Color32 {
        mix(self.bg_primary, self.text_muted, 0.22)
    }

    pub fn track(&self) -> Color32 {
        mix(self.surface, self.text_muted, 0.24)
    }

    pub fn radius_sm(&self) -> f32 {
        self.rounding.max(2.0).min(16.0)
    }

    pub fn radius_md(&self) -> f32 {
        (self.rounding + 2.0).max(4.0).min(20.0)
    }

    pub fn radius_pill(&self) -> f32 {
        999.0
    }

    fn is_light(&self) -> bool {
        let [r, g, b, _] = self.bg_primary.to_srgba_unmultiplied();
        (r as u16 + g as u16 + b as u16) > 380
    }

    /// Применяет тему к egui: палитра, скругления, отступы и мягкие поверхности.
    pub fn apply(&self, ctx: &egui::Context) {
        let mut visuals = if self.is_light() {
            egui::Visuals::light()
        } else {
            egui::Visuals::dark()
        };

        let none = egui::Stroke::NONE;
        visuals.override_text_color = Some(self.text_primary);
        visuals.panel_fill = self.bg_primary;
        visuals.window_fill = self.surface;
        visuals.extreme_bg_color = self.bg_secondary;
        visuals.faint_bg_color = self.surface;
        visuals.window_stroke = none;
        visuals.window_rounding = egui::Rounding::same(self.radius_md());
        visuals.menu_rounding = egui::Rounding::same(self.radius_md());
        visuals.popup_shadow = egui::epaint::Shadow {
            offset: egui::vec2(0.0, 4.0),
            blur: 16.0,
            spread: 0.0,
            color: Color32::from_black_alpha(70),
        };
        visuals.selection.bg_fill = self.accent;
        visuals.selection.stroke = egui::Stroke::new(1.0_f32, self.text_primary);
        visuals.hyperlink_color = self.accent;
        visuals.slider_trailing_fill = true;
        visuals.error_fg_color = self.danger;
        visuals.warn_fg_color = self.accent;

        visuals.widgets.noninteractive.bg_fill = self.bg_primary;
        visuals.widgets.noninteractive.weak_bg_fill = self.bg_primary;
        visuals.widgets.noninteractive.bg_stroke = none;
        visuals.widgets.noninteractive.fg_stroke =
            egui::Stroke::new(1.0_f32, self.text_muted);
        visuals.widgets.noninteractive.rounding = egui::Rounding::same(self.radius_sm());

        visuals.widgets.inactive.bg_fill = self.track();
        visuals.widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
        visuals.widgets.inactive.bg_stroke = none;
        visuals.widgets.inactive.fg_stroke =
            egui::Stroke::new(1.0_f32, self.text_primary);
        visuals.widgets.inactive.rounding = egui::Rounding::same(self.radius_sm());

        visuals.widgets.hovered.bg_fill = self.accent_hover;
        visuals.widgets.hovered.weak_bg_fill = self.hover();
        visuals.widgets.hovered.bg_stroke = none;
        visuals.widgets.hovered.fg_stroke =
            egui::Stroke::new(1.0_f32, self.text_primary);
        visuals.widgets.hovered.rounding = egui::Rounding::same(self.radius_sm());

        visuals.widgets.active.bg_fill = self.accent;
        visuals.widgets.active.weak_bg_fill = self.active();
        visuals.widgets.active.bg_stroke = none;
        visuals.widgets.active.fg_stroke =
            egui::Stroke::new(1.0_f32, self.text_primary);
        visuals.widgets.active.rounding = egui::Rounding::same(self.radius_sm());

        visuals.widgets.open.bg_fill = self.surface;
        visuals.widgets.open.weak_bg_fill = self.surface;
        visuals.widgets.open.bg_stroke = none;
        visuals.widgets.open.fg_stroke =
            egui::Stroke::new(1.0_f32, self.text_primary);
        visuals.widgets.open.rounding = egui::Rounding::same(self.radius_sm());

        ctx.set_visuals(visuals);
        ctx.style_mut(|style| {
            style.spacing.item_spacing = egui::vec2(self.spacing, self.spacing);
            style.spacing.button_padding = egui::vec2(
                (self.spacing * 1.25).max(8.0),
                (self.spacing * 0.65).max(4.0),
            );
            style.spacing.interact_size =
                egui::vec2(18.0 + self.spacing, 18.0 + self.spacing);
            style.spacing.slider_width = 120.0;
            style.spacing.slider_rail_height = 4.0;
        });
    }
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

        theme.rounding = f32::NAN;
        theme.spacing = 999.0;
        theme.sanitize();
        assert_eq!(theme.rounding, 10.0);
        assert_eq!(theme.spacing, 24.0);
    }

    #[test]
    fn custom_theme_is_detected() {
        let mut theme = Theme::midnight();
        assert_eq!(theme.name(), "Midnight");
        theme.accent = Color32::from_rgb(1, 2, 3);
        assert_eq!(theme.name(), "Custom");
    }
}
