# notepad-rs terminal prompt. Runs after your profile, only in notepad-rs
# (turn off with terminal_prompt = own in settings.ini).
# One quiet line: folder, branch, an arrow. The terminal draws the rest
# (status square, time, exit code) from the shell-integration marks.
if (Get-Module PSReadLine) {
    # Undo prompt-engine key handlers (transient prompts, tooltips).
    Set-PSReadLineKeyHandler -Chord Enter -Function AcceptLine
    Set-PSReadLineKeyHandler -Chord Spacebar -Function SelfInsert
    Set-PSReadLineKeyHandler -Chord Ctrl+c -Function CopyOrCancelLine
    Set-PSReadLineOption -ExtraPromptLineCount 0 -ContinuationPrompt '  '
}
$global:__npLast = (Get-History -Count 1).Id
function global:prompt {
    $ok = $?
    $e = [char]27; $bel = [char]7
    $out = ''
    # Result of the command typed at the previous prompt (none for an empty line).
    $h = Get-History -Count 1
    if ($h -and $h.Id -ne $global:__npLast) {
        $global:__npLast = $h.Id
        $code = if ($ok) { 0 } elseif ($global:LASTEXITCODE) { $global:LASTEXITCODE } else { 1 }
        $ms = [int]($h.EndExecutionTime - $h.StartExecutionTime).TotalMilliseconds
        $out += "$e]133;D;$code;$ms$bel"
    } else {
        $out += "$e]133;D$bel"
        $ok = $true
    }
    $loc = $executionContext.SessionState.Path.CurrentLocation
    $path = $loc.ProviderPath
    $leaf = Split-Path -Leaf $path
    if (-not $leaf) { $leaf = $path }
    $parent = Split-Path -Parent $path
    $lead = ''
    if ($path -eq $env:USERPROFILE) { $leaf = '~' }
    elseif ($parent -eq $env:USERPROFILE) { $lead = '~\' }
    elseif ($parent) { $lead = (Split-Path -Leaf $parent) + '\' }
    # Branch from .git/HEAD (no git process per prompt).
    $branch = ''
    if ($loc.Provider.Name -eq 'FileSystem') {
        $d = $path
        while ($d) {
            $g = Join-Path $d '.git'
            if ([IO.File]::Exists($g)) {
                $gd = ([IO.File]::ReadAllText($g) -replace '^gitdir:\s*', '').Trim()
                $g = if ([IO.Path]::IsPathRooted($gd)) { $gd } else { Join-Path $d $gd }
            }
            if ([IO.Directory]::Exists($g)) {
                $head = Join-Path $g 'HEAD'
                if ([IO.File]::Exists($head)) {
                    $t = [IO.File]::ReadAllText($head).Trim()
                    $branch = if ($t -match '^ref: refs/heads/(.+)$') { $Matches[1] } else { $t.Substring(0, [Math]::Min(7, $t.Length)) }
                }
                break
            }
            $d = Split-Path -Parent $d
        }
    }
    $arrow = if (-not $ok) { '31' } elseif ($env:NOTEPAD_ACCENT) { "38;2;$env:NOTEPAD_ACCENT" } else { '33' }
    $out += "$e]133;A$bel$e]9;9;`"$path`"$bel$e]0;$leaf$bel"
    $out += "$e[90m$lead$e[0m$e[1m$leaf$e[22m"
    if ($branch) { $out += "  $e[90m$branch$e[0m" }
    $out += " $e[${arrow}m›$e[0m $e]133;B$bel"
    $out
}
