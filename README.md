# Console Labs

A terminal for Windows 11: PowerShell and Command Prompt commands at the same prompt, tabs and panes, real blur behind the
text, SSH from your own config. One 2 MB program, no browser engine inside. It opens in about a tenth of a second and
takes some 12 MB of memory with a shell open (the shell's own not counted).

![Console Labs](assets/screenshot.png)

**Two languages, one prompt**
- Type `dir /s`, `set X=1`, `if exist a.txt del a.txt` or `build && test` in PowerShell: a line that only the Command Prompt
  understands is given to it. The folder and the variables it leaves behind are kept, so `cd /d D:\` and `set` work.
- The colours tell you which one will run the line, while you type it: blue and purple for the Command Prompt, PowerShell's
  own yellow and green for PowerShell.
- What both understand stays PowerShell's (`dir`, `copy a b`, `echo hi`). Put `cmd /c` in front to choose.

**Windows**
- **Tabs**, and **panes** side by side or one above the other.
- **Blur** (acrylic or mica), opacity, font and all the colours, from one text file that applies as you save it.
- **Drops down** from the top of the screen with Win + the key left of 1, if you turn it on in the menu.
- **Default terminal**: consoles started by other programs open here too, if you turn it on in the menu. Windows hands them
  over through Windows Terminal, so that has to be installed (Windows 11 comes with it).
- **Open in Console Labs** in the menu of folders.

**Commands**
- Jump from one command to the one before, and copy what one printed without selecting it.
- **SSH**: the hosts in your `.ssh\config` are in the menu. It is Windows' own `ssh`; Console Labs stores no passwords.
- `labs` lists the other Protagonist Labs programs that take commands: `labs cron` shows what Cron Labs understands,
  `labs cron list` runs it. Cron Labs, Mail Labs, Net Labs and Stash are in the list, if they are installed.

| Keys | |
|---|---|
| Ctrl+Shift+T, Ctrl+Shift+W | new tab, close the pane or tab |
| Ctrl+Tab, Ctrl+Shift+Tab | next tab, previous tab |
| Alt+Shift+Plus, Alt+Shift+Minus | split to the right, split below |
| Alt+arrows, Alt+Shift+arrows | go to a pane, resize it |
| Ctrl+Up, Ctrl+Down | the command before, the command after |
| Ctrl+Shift+C, Ctrl+V | copy, paste (Ctrl+C copies too while something is selected) |
| Shift+Page Up, Shift+Page Down | scroll |
| right click | paste; copy, while something is selected |

Everything else is in the menu: Ctrl+right click, or a right click on the bar with the tabs.

Free, MIT licence. Windows 11, x64. In English for now.

## Install

Download `ConsoleLabs-<version>-setup.exe` from [Releases](https://github.com/limburatorul/console-labs/releases/latest).
It is in the Start menu as **Terminal (Console Labs)**.

It updates itself: it looks at this repository's latest release when it starts and once a day after, and shows an Update
button when there is a newer one. Nothing is installed until you press it. The file runs only when its size and the SHA-256
GitHub publishes for it match, and Windows asks for your permission as for any installer.

## Theme

**Edit theme** in the menu opens `%APPDATA%\ProtagonistLabs\Console Labs\theme.conf`. Lines like these, all optional:

```
background = #1e2230
opacity = 70
backdrop = acrylic
font = Cascadia Mono
font_size = 12
```

`backdrop` is `acrylic`, `mica` or `none`. The colours are `background`, `foreground`, `cursor`, `selection`, and the
sixteen of a terminal, `black` to `bright_white`.

## Good to know

- Panes run Windows PowerShell 5.1. PowerShell 7 or a WSL shell can be started inside one, but the two-in-one prompt and the
  command jumps are for 5.1.
- A line of several rows is always PowerShell's.
- After `set X=1 && cd ..` everything is kept, but `doskey`, `setlocal` and `prompt` end with the line.

## Build

Rust and the Windows SDK:

```
cargo test
```

```
cargo build --release
```

```
powershell -File packaging\build-release.ps1
```

The last one makes the installer, with Inno Setup 6. The terminal engine is
[alacritty_terminal](https://github.com/alacritty/alacritty); `conpty.dll` and `OpenConsole.exe` are Microsoft's, from
[microsoft/terminal](https://github.com/microsoft/terminal). Their licences come with the program, in `THIRD-PARTY.txt`.
