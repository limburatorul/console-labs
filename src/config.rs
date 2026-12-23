//! What the user can write by hand: the theme file and OpenSSH's own config.

use alacritty_terminal::vte::ansi::Rgb;

pub const DEFAULT_THEME: &str = include_str!("../theme.conf");

const ANSI: [&str; 16] = [
    "black", "red", "green", "yellow", "blue", "magenta", "cyan", "white",
    "bright_black", "bright_red", "bright_green", "bright_yellow",
    "bright_blue", "bright_magenta", "bright_cyan", "bright_white",
];

#[derive(Clone, PartialEq, Debug, Default)]
pub struct Theme {
    pub background: Rgb,
    pub foreground: Rgb,
    pub cursor: Rgb,
    pub selection: Rgb,
    pub ansi: [Rgb; 16],
    pub opacity: f32,
    /// DWMWA_SYSTEMBACKDROP_TYPE: 1 none, 2 mica, 3 acrylic.
    pub backdrop: u32,
    pub font: String,
    pub font_size: f32,
}

impl Theme {
    /// The built-in theme with the file's values on top; a line that makes no sense leaves the built-in value.
    pub fn parse(text: &str) -> Theme {
        let mut t = Theme::default();
        t.apply(DEFAULT_THEME);
        t.apply(text);
        t
    }

    fn apply(&mut self, text: &str) {
        for line in text.lines().map(str::trim).filter(|l| !l.starts_with('#')) {
            let Some((key, value)) = line.split_once('=') else { continue };
            let (key, value) = (key.trim(), value.trim());
            let number = value.parse::<f32>().ok().filter(|n| n.is_finite());
            match key {
                "opacity" => if let Some(n) = number { self.opacity = n.clamp(0.0, 100.0) / 100.0 },
                "font_size" => if let Some(n) = number { self.font_size = n.clamp(6.0, 72.0) },
                "font" if !value.is_empty() => self.font = value.into(),
                "backdrop" => match value {
                    "none" => self.backdrop = 1,
                    "mica" => self.backdrop = 2,
                    "acrylic" => self.backdrop = 3,
                    _ => {}
                },
                _ => {
                    let Some(rgb) = color(value) else { continue };
                    match key {
                        "background" => self.background = rgb,
                        "foreground" => self.foreground = rgb,
                        "cursor" => self.cursor = rgb,
                        "selection" => self.selection = rgb,
                        _ => if let Some(i) = ANSI.iter().position(|n| *n == key) { self.ansi[i] = rgb },
                    }
                }
            }
        }
    }
}

fn color(s: &str) -> Option<Rgb> {
    let hex = s.strip_prefix('#').filter(|h| h.len() == 6 && h.bytes().all(|b| b.is_ascii_hexdigit()))?;
    let n = u32::from_str_radix(hex, 16).ok()?;
    Some(Rgb { r: (n >> 16) as u8, g: (n >> 8) as u8, b: n as u8 })
}

/// The hosts named in an OpenSSH config, patterns left out. The name is typed into a shell, so one with any
/// character a shell could act on is left out too.
// ponytail: `Include` is not followed; read the included files when someone's hosts live there
pub fn ssh_hosts(text: &str) -> Vec<String> {
    let mut hosts: Vec<String> = Vec::new();
    for line in text.lines() {
        let mut words = line.trim().split(|c: char| c.is_whitespace() || c == '=').filter(|w| !w.is_empty());
        if !words.next().is_some_and(|w| w.eq_ignore_ascii_case("host")) { continue }
        for host in words.take_while(|w| !w.starts_with('#')) {
            let safe = !host.starts_with('-') && host.chars().all(|c| c.is_ascii_alphanumeric() || "._-:@".contains(c));
            if safe && !hosts.iter().any(|h| h == host) { hosts.push(host.into()) }
        }
    }
    hosts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn theme_keeps_defaults_for_bad_lines() {
        let base = Theme::parse("");
        assert_eq!(base.background, Rgb { r: 0x0d, g: 0x11, b: 0x17 });
        assert_eq!((base.opacity, base.backdrop, base.font.as_str()), (0.6, 3, "Cascadia Mono"));
        assert!(base.ansi.iter().all(|c| *c != Rgb::default()), "every ANSI colour has a built-in value");
        assert_eq!(Theme::parse("background = red\nopacity = NaN\nred = #12\nred = #é1234\nfont =\nnonsense"), base);
        let t = Theme::parse("# note\nbackground=#ffffff\nopacity = 250\nfont_size = 1\nbright_white = #010203");
        assert_eq!((t.background, t.opacity, t.font_size), (Rgb { r: 255, g: 255, b: 255 }, 1.0, 6.0));
        assert_eq!(t.ansi[15], Rgb { r: 1, g: 2, b: 3 });
    }

    #[test]
    fn ssh_hosts_are_safe_to_type() {
        let text = "Host *\n  User x\nhost nas pi # home\nHost=web\n\tHostName 10.0.0.1\nHost a;calc $(x) -oProxyCommand=calc !no nas";
        assert_eq!(ssh_hosts(text), ["nas", "pi", "web", "calc"]);
    }
}
