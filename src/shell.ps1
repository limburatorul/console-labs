# Run by PowerShell in every new pane, after the user's profile. The prompt and the command are written as links that
# nobody sees, for src/blocks.rs. A line written for the Command Prompt is given to it, by the rules in src/cmd.rs.
$global:__console = @{ n = 0; prompt = $function:prompt; read = $function:PSConsoleHostReadLine }

function global:prompt {
    $text = [string]@(& $__console.prompt)[0]   # first of all: it may look at how the last command ended
    if (!$text) { $text = 'PS>' }
    $__console.n++
    # this link goes on every letter typed, until the line is read; without PSReadLine nobody would close it
    $typed = if ($__console.read) { 'terminal:input' }
    '{0}]8;;terminal:prompt/{1}{0}\{2}{0}]8;;{3}{0}\' -f [char]27, $__console.n, $text, $typed
}

if ($__console.read) {
    function global:PSConsoleHostReadLine {
        $line = & $__console.read
        Write-Host -NoNewline ('{0}]8;;{0}\' -f [char]27)
        if ($line -match '<cmd>' -and $line -notmatch '<powershell>' -and $line -notmatch '\n') {
            # PowerShell ends a string at the curly quotes too
            $line = 'Invoke-CmdLine ''{0}''' -f ($line -replace '[\x27\u2018-\u201b]', '$0$0')
        }
        $line
    }
}

# Runs a line in the Command Prompt. The folder and the variables it leaves behind are taken over, as if it had been
# one shell all along.
function global:Invoke-CmdLine([string]$Line) {
    $cmd = Join-Path $env:SystemRoot 'System32\cmd.exe'
    $after = $null
    if ($Line -match '(^|[\s&|(@])(cd|chdir|set|path|[a-z]:)([\s&|)\\./]|$)') {
        $after = Join-Path $env:TEMP ('console-labs-{0}.txt' -f $PID)
        # an if or a for would take what follows as its own
        if ($Line -match '(^|[&|(])[\s@]*(if|for)\s') { $Line = "($Line)" }
        # No space before the &: it would end up in the variable. 'call' reads the exit code only when its turn comes.
        $Line += '&call set CONSOLE_LABS_EXIT=%^errorlevel%&"{0}" /u /d /s /c "(cd&set)>"{1}""' -f $cmd, $after
    }
    & $cmd /d /s /c " $Line"   # the space makes PowerShell put quotes around it all, which /s takes off again
    if (!$after -or !(Test-Path -LiteralPath $after)) { return }
    $folder, $variables = Get-Content -LiteralPath $after -Encoding Unicode
    Remove-Item -LiteralPath $after
    if ($folder -ne (Get-Location -PSProvider FileSystem).ProviderPath) { Set-Location -LiteralPath $folder }
    $kept = @{ PROMPT = 1 }   # cmd makes this one up
    foreach ($entry in $variables) {
        $name, $value = $entry -split '=', 2
        if (!$name -or $null -eq $value -or $name -eq 'PROMPT') { continue }
        if ($name -eq 'CONSOLE_LABS_EXIT') { $global:LASTEXITCODE = [int]$value; continue }
        $kept[$name] = 1
        $old = (Get-Item -LiteralPath "env:$name" -ErrorAction Ignore).Value
        if ($old -cne $value -and $old -notmatch '\n') { Set-Item -LiteralPath "env:$name" $value }
    }
    Get-ChildItem env: | Where-Object { !$kept[$_.Name] } | Remove-Item
}

# The other Protagonist Labs programs that take commands: 'labs' lists the installed ones, 'labs cron' shows what one
# understands, and with more words the command is run.
$__console.labs = @(
    @('cron', 'Cron Labs', 'cronlabs.cmd', 'help', 'jobs: list, run, stop, history, logs'),
    @('mail', 'Mail Labs', 'mail-labs.exe', '--help', 'mail: send, check, list, read, mark, export'),
    @('net', 'Net Labs', 'netlabs-mcp.exe', 'help', 'network: status, switches, block or limit a program'),
    @('stash', 'Stash', 'Stash.cmd', '-Help', 'backups of Thunderbird, Firefox, Mail Labs: make, restore')
)
function global:labs {
    $name, $rest = $args
    $found = foreach ($app in $__console.labs) {
        foreach ($folder in $env:ProgramFiles, "$env:LOCALAPPDATA\Programs") {
            $path = Join-Path $folder "ProtagonistLabs\$($app[1])\$($app[2])"
            if (Test-Path -LiteralPath $path) {
                [pscustomobject]@{ Command = "labs $($app[0])"; Program = $app[1]; For = $app[4]; Name = $app[0]; Path = $path; Help = $app[3] }
                break
            }
        }
    }
    $app = $found | Where-Object { $name -and $_.Name -eq $name }
    if ($app) {
        $rest = @(if ($rest) { $rest } else { $app.Help })   # an array even for one word: a text would go letter by letter
        & $app.Path @rest
    } elseif ($found) {
        $found | Format-Table Command, Program, For -AutoSize
        '{0} shows what {1} understands; more words after it run a command.' -f @($found)[0].Command, @($found)[0].Program
    } else {
        'No Protagonist Labs program with commands is installed.'
    }
}
