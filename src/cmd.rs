//! Lines for the Command Prompt typed at PowerShell's prompt: which ones they are, and their colours. The shell decides
//! with the same expressions when Enter is pressed (src/shell.ps1), so the colours tell beforehand who will run a line.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line, Point};
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::{Term, TermMode};
use regex_automata::meta::Regex;

use crate::blocks::{INPUT, PROMPT};

/// What PowerShell refuses or takes for something else. Written for .NET and Rust alike, with no quotes in it: \x22 is
/// a double one, \x27 a single one.
const CMD: &str = concat!(
    r"^\s*@?(assoc|ftype|mklink|ver|vol|verify|title|color|rem|call|path)(\s|$)",
    r"|^\s*@?echo[.:]",
    r"|^\s*@?set\s*$|^\s*@?set\s+(/[ap]\s|\x22?[^\s=$-][^=$]*=)",
    r"|^\s*@?(if|for)\s+[^(\s]",
    // a letter after a slash, or one of the few longer ones: anything else may be a folder
    r"|^\s*@?(dir|cd|chdir|del|erase|rd|rmdir|copy|move|start|date|time)(\s+([^|]*\s)?)?/(-?[a-z?4]|a:?[-dhsrlaio]+|o:?[-nesdg]+|t:?[caw]|wait|min|max|low|high)([\s/:\x22|&<>]|$)",
    r"|^\s*@?start\s+\x22\x22",
    r"|^\s*@?where\s+(/|[^\s|{$-]+\s*$)",
    r"|^\s*@?sc\s+(\\\\\S+\s+)?(query|queryex|qc|qdescription|start|stop|config|create|delete|description|failure)(\s|$)",
    r"|^\s*@?fc\s+(/|[^\s$|{-]+\s+[^\s$|{-])",
    // outside quotes: && and ||, a & between two commands, the nul device
    r"|^([^\x22\x27]|\x22[^\x22]*\x22|\x27[^\x27]*\x27)*(&&|\|\||[^\s|;=({&,>]\s+&\s+\S|>\s*nul([\s&|)]|$))",
    r"|%[a-z_][\w()]*%",
);

/// What stays PowerShell's whatever else is in it: variables, groups, blocks, and its own commands.
const POWERSHELL: &str = concat!(
    r"^\s*([$(\[{#&]|@[({]|\.\s",
    r"|(add|clear|convertfrom|convertto|copy|disable|enable|export|foreach|format|get|import|install|invoke|join|measure|move|new|out|read|remove",
    r"|rename|resolve|select|set|sort|split|start|stop|test|update|where|write)-[a-z])",
);

/// What PowerShell runs first in a new pane.
pub fn setup() -> String {
    include_str!("shell.ps1").replace("<cmd>", CMD).replace("<powershell>", POWERSHELL)
}

fn is_cmd(line: &str) -> bool {
    static RULES: LazyLock<[Regex; 2]> = LazyLock::new(|| [CMD, POWERSHELL].map(|rule| Regex::new(&format!("(?i){rule}")).unwrap()));
    RULES[0].is_match(line) && !RULES[1].is_match(line)
}

const COMMAND: usize = 12;
const KEYWORD: usize = 13;
const SWITCH: usize = 5;
const TEXT: usize = 3;
const VARIABLE: usize = 14;
const SIGN: usize = 15;
const PLAIN: usize = 7;

/// The colour of every letter, by its number in the theme: blues and purples, where PowerShell has yellows and greens.
fn paint(line: &[char]) -> Vec<usize> {
    const KEYWORDS: [&str; 13] = ["if", "not", "exist", "defined", "errorlevel", "else", "for", "in", "do", "call", "set", "rem", "goto"];
    let mut colors = Vec::with_capacity(line.len());
    let mut first = true; // the next word is a command
    while let Some(c) = line.get(colors.len()).copied() {
        let rest = &line[colors.len()..];
        let until = |end: &dyn Fn(char) -> bool| rest[1..].iter().position(|c| end(*c)).map_or(rest.len(), |i| i + 1);
        let (length, color) = match c {
            ' ' | '\t' | '@' => (1, PLAIN),
            '&' | '|' | '(' => { first = true; (1, SIGN) }
            ')' | '<' | '>' => (1, SIGN),
            '"' => { first = false; ((until(&|c| c == '"') + 1).min(rest.len()), TEXT) }
            // %NAME%, or %i and %~i in a for
            '%' => match until(&|c| !c.is_alphanumeric() && !"_()".contains(c)) {
                n if n > 1 && rest.get(n) == Some(&'%') => (n + 1, VARIABLE),
                1 if rest.get(1) == Some(&'~') => (until(&|c| c != '~' && !c.is_alphanumeric()), VARIABLE),
                _ => (rest.len().min(2), VARIABLE),
            },
            '/' => (until(&|c| " \t/\"&|<>".contains(c)), SWITCH),
            _ => {
                let n = until(&|c| " \t/\"&|<>()%".contains(c));
                let word: String = rest[..n].iter().collect::<String>().to_lowercase();
                if KEYWORDS.contains(&word.as_str()) {
                    first = matches!(word.as_str(), "do" | "else" | "call");
                    (n, KEYWORD)
                } else {
                    (n, if std::mem::take(&mut first) { COMMAND } else { PLAIN })
                }
            }
        };
        colors.resize(colors.len() + length, color);
    }
    colors
}

/// The colours of the Command Prompt lines on show, instead of those PowerShell gave them.
pub fn colors<T>(term: &Term<T>) -> BTreeMap<Point, usize> {
    let mut found = BTreeMap::new();
    if term.mode().contains(TermMode::ALT_SCREEN) { return found }
    let (grid, last) = (term.grid(), term.last_column());
    let typed = |line: Line, column: usize| grid[line][Column(column)].hyperlink().is_some_and(|l| l.uri() == INPUT);
    let wraps = |line: Line| grid[line][last].flags.contains(Flags::WRAPLINE);
    let mut top = Line(-(grid.display_offset() as i32));
    let bottom = top + term.screen_lines() - 1;
    while top > grid.topmost_line() && typed(top, 0) && wraps(top - 1) { top -= 1 } // a long line that starts above
    let mut line = top;
    while line <= bottom {
        let prompt = (0..=last.0).rfind(|c| grid[line][Column(*c)].hyperlink().is_some_and(|l| l.uri().starts_with(PROMPT)));
        let start = line;
        line += 1;
        let Some(prompt) = prompt else { continue };
        while line <= bottom && wraps(line - 1) && typed(line, 0) { line += 1 }
        if line <= bottom && typed(line, 0) { continue } // several lines: PowerShell's
        let mut places: Vec<Point> = (start.0..line.0).map(Line)
            .flat_map(|l| (if l == start { prompt + 1 } else { 0 }..=last.0).map(move |c| Point::new(l, Column(c))))
            .filter(|p| !grid[*p].flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)).collect();
        let end = places.iter().rposition(|p| typed(p.line, p.column.0) && grid[*p].c != ' ').map_or(0, |i| i + 1);
        places.truncate(end);
        let text: Vec<char> = places.iter().map(|p| grid[*p].c).collect();
        if is_cmd(&text.iter().collect::<String>()) { found.extend(places.into_iter().zip(paint(&text))) }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn who_runs_a_line() {
        for line in [
            "dir /s", "dir /b *.txt", "DIR /AD", "dir/w", "dir \"C:\\Program Files\" /o-d", "cd /d D:\\", "del /q a.txt", "rd /s /q build", "copy /y a b",
            "set X=1", "set \"X=a b\"", "set", "set /a 1+2", "set /p x=Name: ", "echo %PATH%", "echo.", "cd %TEMP%", "if exist a.txt echo yes",
            "if not exist b md b", "for %i in (1 2 3) do echo %i", "for /f \"delims=\" %a in ('ver') do @echo %a", "ver", "vol c:", "mklink /j a b",
            "git add . && git commit", "a || b", "echo a & echo b", "ping host > nul", "type x 2>nul", "start \"\" notepad", "start /wait setup.exe",
            "where git", "where /r . *.rs", "sc query wuauserv", "fc a.txt b.txt", "rem note", "time /t", "title Work", "@echo off && dir", "\"C:\\a b\\x.exe\" && dir",
        ] { assert!(is_cmd(line), "{line} is for the Command Prompt") }
        for line in [
            "", "dir", "dir -Recurse", "ls /windows", "cd /windows", "cd C:\\x", "Get-ChildItem | where Name -like a*", "gci | % { $_.Name }", "1..3 | %{ $_ % 2 }",
            "$x = 'a && b'", "$env:PATH", "set-location C:\\", "if ($a) { 1 }", "for ($i = 0; $i -lt 3; $i++) { $i }", "foreach ($a in 1..3) { $a }",
            "echo 'a && b'", "echo \"a || b\"", "git status", "ipconfig /all", "ping 1.1.1.1", "& 'C:\\a b.exe' /s", "ps | where { $_.CPU }", "gps | where CPU -gt 1",
            "Write-Output \"%PATH%\"", "sc a.txt hello", "ls | fc", "start notepad", "start https://example.com", "copy a b", "echo hi > a.txt", "npm run x 2>&1",
            "[int]5", "(dir).Count", "@(1, 2)", "# a && b", "Get-Date | Set-Content x", "dir | sort Length", "cmd /c dir", "verify.exe", "time", "echo hello",
        ] { assert!(!is_cmd(line), "{line} is for PowerShell") }
    }

    #[test]
    fn colours_of_a_line() {
        let show = |line: &str| paint(&line.chars().collect::<Vec<_>>()).iter()
            .map(|c| match *c { COMMAND => 'c', KEYWORD => 'k', SWITCH => 's', TEXT => 't', VARIABLE => 'v', SIGN => '&', _ => '.' }).collect::<String>();
        assert_eq!(show("dir /s \"a b\""), "ccc.ss.ttttt");
        assert_eq!(show("echo %PATH%&&ver>nul"), "cccc.vvvvvv&&ccc&...");
        assert_eq!(show("if exist a (del a)"), "kk.kkkkk...&ccc..&");
        assert_eq!(show("for %i in (1) do echo %~ni"), "kkk.vv.kk.&c&.kk.cccc.vvvv");
        for odd in ["%", "\"", "/", "echo %", "a \"b", "%~", "%%i", "%x", "ă %ă% /"] { assert_eq!(show(odd).chars().count(), odd.chars().count(), "{odd}") }
    }
}
