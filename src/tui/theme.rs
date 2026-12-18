//! Color themes for the terminal UI.

use ratatui::style::Color;

use crate::config::Theme as ConfigTheme;

#[derive(Debug, Clone, Copy)]
pub struct Theme {
    pub bg: Color,
    pub fg: Color,
    pub muted: Color,
    pub accent: Color,
    pub ok: Color,
    pub warning: Color,
    pub critical: Color,
    pub border: Color,
    pub border_focus: Color,
}

impl Theme {
    pub fn from_config(theme: ConfigTheme) -> Self {
        match theme {
            ConfigTheme::Dark => Self::dark(),
            ConfigTheme::Light => Self::light(),
        }
    }

    pub fn dark() -> Self {
        Self {
            bg: Color::Reset,
            fg: Color::Gray,
            muted: Color::DarkGray,
            accent: Color::Cyan,
            ok: Color::Green,
            warning: Color::Yellow,
            critical: Color::Red,
            border: Color::DarkGray,
            border_focus: Color::Cyan,
        }
    }

    pub fn light() -> Self {
        Self {
            bg: Color::Reset,
            fg: Color::Black,
            muted: Color::DarkGray,
            accent: Color::Blue,
            ok: Color::Green,
            warning: Color::Yellow,
            critical: Color::Red,
            border: Color::Gray,
            border_focus: Color::Blue,
        }
    }

    /// Severity color for a percentage value.
    pub fn severity(&self, percent: f64) -> Color {
        if !percent.is_finite() {
            self.muted
        } else if percent >= 90.0 {
            self.critical
        } else if percent >= 75.0 {
            self.warning
        } else {
            self.ok
        }
    }
}
