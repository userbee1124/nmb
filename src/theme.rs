use eframe::egui::{self, Color32};

/// Простая тёмная тема: несколько базовых цветов и радиусов скругления.
#[derive(Clone, Copy)]
pub struct Theme {
    /// Основной фон окна и центральной области.
    pub bg: Color32,
    /// Фон левой боковой панели.
    pub bg_sidebar: Color32,
    /// Фон нижней панели плеера.
    pub bg_player: Color32,
    /// Фон полей ввода и лёгких поверхностей.
    pub surface: Color32,
    /// Фон при наведении.
    pub hover: Color32,
    /// Фон активного элемента (вкладка, выбранный трек).
    pub active: Color32,
    /// Акцентный цвет.
    pub accent: Color32,
    /// Основной текст.
    pub text: Color32,
    /// Второстепенный текст.
    pub text_muted: Color32,
    /// Тонкий разделитель над нижней панелью.
    pub separator: Color32,
    /// Дорожка слайдеров.
    pub track: Color32,
    pub radius_sm: f32,
    pub radius_md: f32,
    pub radius_pill: f32,
}

impl Theme {
    pub fn dark() -> Self {
        Self {
            bg: Color32::from_rgb(0x12, 0x12, 0x14),        // #121214
            bg_sidebar: Color32::from_rgb(0x0E, 0x0E, 0x10), // #0E0E10
            bg_player: Color32::from_rgb(0x18, 0x18, 0x1C),  // #18181C
            surface: Color32::from_rgb(0x1C, 0x1C, 0x22),
            hover: Color32::from_rgb(0x22, 0x22, 0x2A),
            active: Color32::from_rgb(0x25, 0x24, 0x3A),
            accent: Color32::from_rgb(0x6C, 0x63, 0xFF), // #6C63FF
            text: Color32::from_rgb(0xF2, 0xF2, 0xF5),
            text_muted: Color32::from_rgb(0x8C, 0x8C, 0x99),
            separator: Color32::from_rgb(0x26, 0x26, 0x2D),
            track: Color32::from_rgb(0x2E, 0x2E, 0x38),
            radius_sm: 8.0,
            radius_md: 10.0,
            radius_pill: 999.0,
        }
    }

    /// Применяет тему к контексту egui: убирает стандартные рамки и задаёт палитру.
    pub fn apply(&self, ctx: &egui::Context) {
        let mut visuals = egui::Visuals::dark();

        visuals.override_text_color = Some(self.text);
        visuals.panel_fill = self.bg;
        visuals.window_fill = self.bg;
        visuals.extreme_bg_color = self.surface;
        visuals.faint_bg_color = self.surface;
        visuals.window_stroke = egui::Stroke::NONE;
        visuals.window_rounding = egui::Rounding::same(self.radius_md);
        visuals.menu_rounding = egui::Rounding::same(self.radius_md);
        visuals.popup_shadow = egui::epaint::Shadow {
            offset: egui::vec2(0.0, 4.0),
            blur: 16.0,
            spread: 0.0,
            color: Color32::from_black_alpha(80),
        };

        visuals.selection.bg_fill = self.accent;
        visuals.selection.stroke = egui::Stroke::new(1.0_f32, self.text);
        visuals.hyperlink_color = self.accent;
        visuals.slider_trailing_fill = true;

        let none = egui::Stroke::NONE;

        // Неинтерактивные элементы (подписи, разделители) — без обводок.
        visuals.widgets.noninteractive.bg_fill = self.bg;
        visuals.widgets.noninteractive.weak_bg_fill = self.bg;
        visuals.widgets.noninteractive.bg_stroke = none;
        visuals.widgets.noninteractive.fg_stroke = egui::Stroke::new(1.0_f32, self.text_muted);
        visuals.widgets.noninteractive.rounding = egui::Rounding::same(self.radius_sm);

        // Обычное состояние: прозрачные кнопки, тёмная дорожка слайдера.
        visuals.widgets.inactive.bg_fill = self.track;
        visuals.widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
        visuals.widgets.inactive.bg_stroke = none;
        visuals.widgets.inactive.fg_stroke = egui::Stroke::new(1.0_f32, self.text);
        visuals.widgets.inactive.rounding = egui::Rounding::same(self.radius_sm);

        // Наведение: мягкая подложка у кнопок, акцентный бегунок слайдера.
        visuals.widgets.hovered.bg_fill = self.accent;
        visuals.widgets.hovered.weak_bg_fill = self.hover;
        visuals.widgets.hovered.bg_stroke = none;
        visuals.widgets.hovered.fg_stroke = egui::Stroke::new(1.0_f32, self.text);
        visuals.widgets.hovered.rounding = egui::Rounding::same(self.radius_sm);

        // Нажатие / перетаскивание.
        visuals.widgets.active.bg_fill = self.accent;
        visuals.widgets.active.weak_bg_fill = self.active;
        visuals.widgets.active.bg_stroke = none;
        visuals.widgets.active.fg_stroke = egui::Stroke::new(1.0_f32, self.text);
        visuals.widgets.active.rounding = egui::Rounding::same(self.radius_sm);

        ctx.set_visuals(visuals);

        ctx.style_mut(|style| {
            style.spacing.item_spacing = egui::vec2(8.0, 8.0);
            style.spacing.button_padding = egui::vec2(8.0, 5.0);
            style.spacing.interact_size = egui::vec2(18.0, 18.0);
            style.spacing.slider_width = 120.0;
            style.spacing.slider_rail_height = 4.0;
        });
    }
}
