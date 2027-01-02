pub const THEME_CSS: &str = include_str!("../ui/theme.css");

pub fn inject_theme_css(html: &str) -> String {
    let style_block = format!("<style id=\"__oxion_theme_css\">{THEME_CSS}</style>");
    if html.contains("<style id=\"__oxion_theme_css\"></style>") {
        html.replace("<style id=\"__oxion_theme_css\"></style>", &style_block)
    } else {
        format!("{style_block}\n{html}")
    }
}
