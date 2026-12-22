use gpui_kit::{
    component::{
        highlighter::ThemeStyle,
        theme::{Theme, ThemeMode},
    },
    *,
};

pub const BG_APP: u32 = 0x12141c;
pub const BG_CHROME: u32 = 0x0d0f15;
pub const BG_TABSTRIP: u32 = 0x0f1118;
pub const BG_SIDEBAR: u32 = 0x161923;
pub const BG_FIELD: u32 = 0x171a24;
pub const BG_INPUT: u32 = 0x1a1d28;
pub const BG_RAISED: u32 = 0x1d2030;
pub const BG_ROW_HOVER: u32 = 0x1b1e2b;
pub const BG_SELECTED: u32 = 0x252842;
pub const BG_RAIL_SELECTED: u32 = 0x22253a;
pub const BG_SEGMENT_ON: u32 = 0x2a2e40;
pub const BORDER: u32 = 0x252936;
pub const BORDER_INPUT: u32 = 0x262a37;
pub const BORDER_STRONG: u32 = 0x343949;
pub const TEXT: u32 = 0xe6e7ee;
pub const TEXT_SECONDARY: u32 = 0xc9cbd8;
pub const TEXT_MUTED: u32 = 0x9a9db0;
pub const TEXT_SUBTLE: u32 = 0x6e7287;
pub const ACCENT: u32 = 0x9b98f8;
pub const ACCENT_TEXT: u32 = 0xb4b2ff;
pub const ACCENT_TEXT_STRONG: u32 = 0xd6d5ff;
pub const ON_ACCENT: u32 = 0x12141c;
pub const SUCCESS: u32 = 0x5ee3bb;
pub const SUCCESS_BG: u32 = 0x163a33;
pub const DANGER: u32 = 0xff9b9b;
pub const DANGER_BG: u32 = 0x3d1d26;
pub const DANGER_BANNER_BG: u32 = 0x2a1b22;
pub const DANGER_BANNER_BORDER: u32 = 0x5a2a38;
pub const DANGER_BANNER_TEXT: u32 = 0xffc2cc;
pub const WARNING: u32 = 0xf5b65c;
pub const PUT: u32 = 0x8fb8ff;
pub const PATCH: u32 = 0xd0a8ff;
pub const BORDER_RESPONSE: u32 = 0x1f2230;
pub const POPOVER_SHADOW: u32 = 0x000000;

pub const MONO: &str = "DejaVu Sans Mono";
pub const BASE_SIZE: f32 = 13.;
pub const CODE_SIZE: f32 = 12.5;
pub const CODE_LINE: f32 = 20.;

pub fn apply(cx: &mut App) {
    Theme::change(ThemeMode::Dark, None, cx);
    let theme = Theme::global_mut(cx);
    theme.colors.background = rgb(BG_APP).into();
    theme.colors.foreground = rgb(TEXT).into();
    theme.colors.border = rgb(BORDER).into();
    theme.colors.input = rgb(BORDER_INPUT).into();
    theme.colors.primary = rgb(ACCENT).into();
    theme.colors.primary_foreground = rgb(ON_ACCENT).into();
    theme.colors.muted_foreground = rgb(TEXT_MUTED).into();
    theme.colors.ring = rgb(ACCENT).into();
    theme.colors.popover = rgb(BG_RAISED).into();
    theme.colors.popover_foreground = rgb(TEXT).into();
    theme.colors.list_hover = rgb(BG_ROW_HOVER).into();
    theme.colors.list_active = rgb(BG_SELECTED).into();
    theme.mono_font_family = MONO.into();
    theme.mono_font_size = px(CODE_SIZE);
    let highlight = std::sync::Arc::make_mut(&mut theme.highlight_theme);
    highlight.style.editor_background = Some(rgb(BG_FIELD).into());
    highlight.style.editor_gutter_background = Some(rgb(BG_FIELD).into());
    highlight.style.editor_active_line = None;
    highlight.style.editor_invisible = Some(rgb(BORDER).into());
    // Cores de sintaxe do JSON: chave, texto, número e booleano/nulo bem distintos
    // e com contraste no fundo do editor (`BG_FIELD`).
    highlight.style.syntax.property = Some(syntax_style(ACCENT_TEXT));
    highlight.style.syntax.string = Some(syntax_style(SUCCESS));
    highlight.style.syntax.string_escape = Some(syntax_style(SUCCESS));
    highlight.style.syntax.number = Some(syntax_style(WARNING));
    highlight.style.syntax.boolean = Some(syntax_style(DANGER));
    highlight.style.syntax.constant = Some(syntax_style(DANGER));
    theme.tokens = (&theme.colors).into();
}

fn syntax_style(color: u32) -> ThemeStyle {
    serde_json::from_value(serde_json::json!({
        "color": format!("#{color:06x}"),
    }))
    .expect("cor de sintaxe válida")
}

pub fn method_color(method: &str) -> u32 {
    match method {
        "GET" => SUCCESS,
        "POST" => WARNING,
        "PUT" => PUT,
        "PATCH" => PATCH,
        "DELETE" => DANGER,
        _ => ACCENT_TEXT,
    }
}
