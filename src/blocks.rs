//! Commands and their output, told apart in the history. The engine keeps no marks for them, but it keeps links with
//! every letter, through scrolling and resizing: so the prompt and the command are written as links nobody sees.

use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::Term;

const PROMPT: &str = "terminal:prompt/";
const INPUT: &str = "terminal:input";

/// Run by PowerShell after the user's profile, on the command line, so no double quotes. Wraps the prompt it finds, and
/// calls it first of all: it may look at how the last command ended. The link opened after the prompt goes on every
/// letter typed, until the line is read; without PSReadLine nobody would close it, so it is not opened.
pub const SETUP: &str = "$global:__terminal = @{ n = 0; prompt = $function:prompt; read = $function:PSConsoleHostReadLine }; \
    function global:prompt { \
        $text = [string]@(& $__terminal.prompt)[0]; \
        if (!$text) { $text = 'PS>' }; \
        $__terminal.n++; \
        $input_link = if ($__terminal.read) { 'terminal:input' }; \
        '{0}]8;;terminal:prompt/{1}{0}\\{2}{0}]8;;{3}{0}\\' -f [char]27, $__terminal.n, $text, $input_link \
    }; \
    if ($__terminal.read) { \
        function global:PSConsoleHostReadLine { \
            $line = & $__terminal.read; \
            Write-Host -NoNewline ('{0}]8;;{0}\\' -f [char]27); \
            $line \
        } \
    }";

#[derive(Debug, PartialEq)]
pub struct Block {
    /// The prompt's number: the lines move as more output comes, this does not.
    pub id: String,
    pub top: Line,
    /// The last line of the command.
    pub command: Line,
    /// First and last line, without the empty ones around; none when the command printed nothing, or was not given yet.
    pub output: Option<(Line, Line)>,
    pub bottom: Line,
}

// ponytail: reads the whole history each time it is asked, some milliseconds for 10,000 lines; only keys and the menu ask
pub fn blocks<T>(term: &Term<T>) -> Vec<Block> {
    let grid = term.grid();
    let link = |line: Line, column: usize| grid[line][Column(column)].hyperlink();
    let end = grid.cursor.point.line;
    let mut found: Vec<Block> = Vec::new();
    for line in (grid.topmost_line().0..=end.0).map(Line) {
        let id = (0..grid.columns()).find_map(|c| link(line, c)?.uri().strip_prefix(PROMPT).map(str::to_owned));
        match (id, found.last_mut()) {
            // a prompt of several lines
            (Some(id), Some(last)) if last.id == id => last.command = line,
            (Some(id), last) => {
                if let Some(last) = last { last.bottom = line - 1 }
                found.push(Block { id, top: line, command: line, output: None, bottom: end });
            }
            // the first letter tells: what completion menus leave further right stays marked under the output
            (None, Some(last)) if last.command + 1 == line && link(line, 0).is_some_and(|l| l.uri() == INPUT) => last.command = line,
            _ => {}
        }
    }
    let written = |line: &i32| (0..grid.columns()).any(|c| !matches!(grid[Line(*line)][Column(c)].c, ' ' | '\t'));
    for block in &mut found {
        let mut lines = block.command.0 + 1..=block.bottom.0;
        if let Some(first) = lines.find(written) {
            block.output = Some((Line(first), Line(lines.rfind(written).unwrap_or(first))));
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::term::Config;
    use alacritty_terminal::vte::ansi::Processor;

    struct Size(usize, usize);
    impl Dimensions for Size {
        fn total_lines(&self) -> usize { self.1 }
        fn screen_lines(&self) -> usize { self.1 }
        fn columns(&self) -> usize { self.0 }
    }

    fn ask(n: u32, prompt: &str, command: &str) -> String {
        format!("\x1b]8;;{PROMPT}{n}\x1b\\{prompt}\x1b]8;;{INPUT}\x1b\\{command}\x1b]8;;\x1b\\\r\n")
    }

    #[test]
    fn finding() {
        let mut term = Term::new(Config::default(), &Size(20, 6), VoidListener);
        let mut feed = |term: &mut _, text: &str| Processor::<alacritty_terminal::vte::ansi::StdSyncHandler>::new().advance(term, text.as_bytes());
        feed(&mut term, "Welcome\r\n");
        feed(&mut term, &(ask(1, "PS> ", "dir") + "\r\none\r\n\r\ntwo\r\n\r\n"));
        feed(&mut term, &ask(2, "PS> ", "cd"));
        feed(&mut term, &(ask(3, "~\r\n> ", "a long command that wraps") + "x\r\n"));
        feed(&mut term, &ask(4, "PS> ", "").replace("\r\n", ""));
        let lines = |term: &Term<_>| blocks(term).iter().map(|b| (b.id.clone(), b.top.0, b.command.0, b.output.map(|o| (o.0.0, o.1.0)), b.bottom.0)).collect::<Vec<_>>();
        // 13 lines, the last 6 on the screen: the first is -7
        let n = |s: &str| s.to_owned();
        assert_eq!(lines(&term), [
            (n("1"), -6, -6, Some((-4, -2)), -1), (n("2"), 0, 0, None, 0), (n("3"), 1, 3, Some((4, 4)), 4), (n("4"), 5, 5, None, 5),
        ]);
        // wider: the long command takes one line less
        term.resize(Size(40, 6));
        assert_eq!(lines(&term).iter().map(|b| b.2 - b.1).collect::<Vec<_>>(), [0, 0, 1, 0]);
        assert_eq!(blocks(&Term::new(Config::default(), &Size(20, 6), VoidListener)), []);
    }
}
