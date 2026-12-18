#requires -Version 5.1
<#
.SYNOPSIS
Records Windows UI latency during real resize, move and key repeat.
.DESCRIPTION
Runs an existing executable with an isolated workspace for each composition mode.
Open Working Tree and select a changed file so the list, diff and repository panes
are visible during both resize phases.
Use the same monitor, initial window size, repository and input field in both modes.
Results include UI message response times, window geometry and, where available,
UI Automation text-length changes. The script does not store the field contents.
Supply a PresentMon 2.x console executable for frame timing. Compare its
CPUStartQPCTime with StartQpcMs and EndQpcMs in summary.json.
Message probes and UI Automation timestamps are diagnostic signals, not display
latency. Windows can move an existing surface without a new application frame.
.EXAMPLE
powershell -NoProfile -File .\client\windows\ui-performance.ps1 -ExePath .\client\target\release\githalo.exe
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$ExePath,
    [ValidateSet('Default','NoDirectComposition','Both')][string]$Mode = 'Both',
    [ValidateRange(4,30)][int]$Seconds = 8,
    [string]$PresentMonPath,
    [string]$OutputDirectory = (Join-Path ([IO.Path]::GetTempPath()) 'githalo-ui-performance')
)
$ErrorActionPreference = 'Stop'
if ([Environment]::OSVersion.Platform -ne [PlatformID]::Win32NT) { throw 'This capture requires Windows.' }
$exe = (Resolve-Path -LiteralPath $ExePath).ProviderPath
if ($PresentMonPath) { $PresentMonPath = (Resolve-Path -LiteralPath $PresentMonPath).ProviderPath }

if (-not ('GitHaloUiProbe.Native' -as [type])) {
    Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
namespace GitHaloUiProbe {
    public static class Native {
        [StructLayout(LayoutKind.Sequential)]
        public struct Rect { public int Left, Top, Right, Bottom; }
        [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
        [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr window, out Rect rect);
        [DllImport("user32.dll")] public static extern short GetAsyncKeyState(int key);
        [DllImport("user32.dll", EntryPoint="SendMessageTimeoutW")]
        public static extern IntPtr SendMessageTimeout(IntPtr window, uint message, UIntPtr wparam, IntPtr lparam,
                                                      uint flags, uint timeout, out UIntPtr result);
    }
}
'@
}

$uiaAvailable = $false
try {
    Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes
    if (-not ('GitHaloUiProbe.TextProbe' -as [type])) {
        $references = @(
            [System.Windows.Automation.AutomationElement].Assembly.Location
            [System.Windows.Automation.AutomationProperty].Assembly.Location
        )
        Add-Type -ReferencedAssemblies $references -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Windows.Automation;
namespace GitHaloUiProbe {
    public sealed class TextProbe : IDisposable {
        public sealed class Sample { public double QpcMs {get;set;} public int Length {get;set;} }
        readonly AutomationElement field;
        readonly AutomationPropertyChangedEventHandler handler;
        readonly List<Sample> samples = new List<Sample>();
        public TextProbe(int processId) {
            field = AutomationElement.FocusedElement;
            if (field == null || field.Current.ProcessId != processId ||
                field.Current.ControlType != ControlType.Edit)
                throw new InvalidOperationException("Focus an edit field in the test window.");
            object pattern;
            if (!field.TryGetCurrentPattern(ValuePattern.Pattern, out pattern))
                throw new InvalidOperationException("The selected edit field has no UI Automation Value pattern.");
            Record(((ValuePattern)pattern).Current.Value);
            handler = (sender, args) => Record(args.NewValue as string);
            Automation.AddAutomationPropertyChangedEventHandler(field, TreeScope.Element, handler, ValuePattern.ValueProperty);
        }
        void Record(string value) {
            if (value == null) return;
            lock (samples) {
                samples.Add(new Sample { QpcMs = Stopwatch.GetTimestamp() * 1000.0 / Stopwatch.Frequency, Length = value.Length });
            }
        }
        public Sample[] GetSamples() { lock (samples) return samples.ToArray(); }
        public void Dispose() { Automation.RemoveAutomationPropertyChangedEventHandler(field, handler); }
    }
}
'@
    }
    $uiaAvailable = $true
} catch {
    Write-Warning "UI Automation is unavailable. Window and frame capture still work. $($_.Exception.Message)"
}

function Get-QpcMs {
    [Diagnostics.Stopwatch]::GetTimestamp() * 1000.0 / [Diagnostics.Stopwatch]::Frequency
}

function Measure-Phase($Process, [IntPtr]$Window, $Phase, [string]$Folder) {
    Write-Host ''
    Write-Host "$($Phase.Name) - $($Phase.Instruction)"
    [void](Read-Host 'Press Enter and switch to the test window. Capture starts after 3 seconds')
    Start-Sleep -Seconds 3

    $textProbe = $null
    if ($Phase.Name -eq 'key-repeat' -and $uiaAvailable) {
        try { $textProbe = [GitHaloUiProbe.TextProbe]::new($Process.Id) }
        catch { Write-Warning $_.Exception.Message }
    }
    $samples = [Collections.Generic.List[object]]::new()
    $Process.Refresh()
    $cpuStart = $Process.TotalProcessorTime.TotalMilliseconds
    Write-Host "START ($Seconds seconds)"
    try { [Console]::Beep(850, 90) } catch { }
    $start = Get-QpcMs
    try {
        do {
            if ($Process.HasExited) { throw 'The test application exited during capture.' }
            $stamp = Get-QpcMs
            $rect = New-Object GitHaloUiProbe.Native+Rect
            if (![GitHaloUiProbe.Native]::GetWindowRect($Window, [ref]$rect)) {
                throw 'The test window is no longer available.'
            }
            $active = [GitHaloUiProbe.Native]::GetForegroundWindow() -eq $Window
            $held = $active -and $Phase.Name -eq 'key-repeat' -and
                ([GitHaloUiProbe.Native]::GetAsyncKeyState(0x41) -lt 0)
            $response = [UIntPtr]::Zero
            $clock = [Diagnostics.Stopwatch]::StartNew()
            # WM_NULL with SMTO_BLOCK | SMTO_ABORTIFHUNG | SMTO_ERRORONEXIT.
            $ok = [GitHaloUiProbe.Native]::SendMessageTimeout($Window, 0, [UIntPtr]::Zero, [IntPtr]::Zero, 0x23, 80, [ref]$response) -ne [IntPtr]::Zero
            $samples.Add([pscustomobject]@{
                QpcMs = $stamp; ProbeMs = [Math]::Round($clock.Elapsed.TotalMilliseconds, 3)
                Responded = $ok; Foreground = $active; HeldA = $held
                X = $rect.Left; Y = $rect.Top; Right = $rect.Right
                Width = $rect.Right - $rect.Left; Height = $rect.Bottom - $rect.Top
            })
            Start-Sleep -Milliseconds 20
        } while ((Get-QpcMs) -lt ($start + $Seconds * 1000))
    } finally {
        if ($textProbe) { $textProbe.Dispose() }
    }
    $end = Get-QpcMs
    $Process.Refresh()
    $cpuMs = $Process.TotalProcessorTime.TotalMilliseconds - $cpuStart
    try { [Console]::Beep(550, 120) } catch { }
    $samples | Export-Csv -LiteralPath (Join-Path $Folder "$($Phase.Name).csv") -NoTypeInformation
    $textEventCount = $null
    $longestValueGap = $null
    $largestValueStep = $null
    if ($textProbe) {
        $textSamples = @($textProbe.GetSamples() | Sort-Object QpcMs)
        $events = @($textSamples | Where-Object { $_.QpcMs -ge $start -and $_.QpcMs -le $end })
        $textEventCount = $events.Count
        if ($events.Count -gt 1) {
            $longestValueGap = 0.0
            $largestValueStep = 0
            for ($i = 1; $i -lt $events.Count; $i++) {
                $longestValueGap = [Math]::Max($longestValueGap, $events[$i].QpcMs - $events[$i - 1].QpcMs)
                $largestValueStep = [Math]::Max($largestValueStep, [Math]::Abs($events[$i].Length - $events[$i - 1].Length))
            }
        }
        $textSamples | Export-Csv -LiteralPath (Join-Path $Folder 'typing-value-length.csv') -NoTypeInformation
    }
    $activeSamples = @($samples | Where-Object Foreground)
    $responses = @($activeSamples | Where-Object Responded | ForEach-Object ProbeMs | Sort-Object)
    $failures = @($activeSamples | Where-Object { !$_.Responded }).Count
    $p95 = if ($responses.Count) { $responses[[int][Math]::Ceiling($responses.Count * 0.95) - 1] } else { $null }
    $activity = switch ($Phase.Name) {
        { $_ -in 'resize-left', 'resize-right' } {
            $movingEdge = if ($_ -eq 'resize-left') { 'X' } else { 'Right' }
            $fixedEdge = if ($_ -eq 'resize-left') { 'Right' } else { 'X' }
            $moving = $activeSamples | Measure-Object -Property $movingEdge -Minimum -Maximum
            $fixed = $activeSamples | Measure-Object -Property $fixedEdge -Minimum -Maximum
            ($moving.Maximum - $moving.Minimum -gt 16) -and ($fixed.Maximum - $fixed.Minimum -le 2)
        }
        'move' { @($activeSamples | ForEach-Object { "$($_.X),$($_.Y)" } | Sort-Object -Unique).Count -gt 1 }
        'key-repeat' { @($activeSamples | Where-Object HeldA).Count -gt 0 }
        default { $activeSamples.Count -gt 0 }
    }
    Write-Host "STOP. Foreground samples: $($activeSamples.Count). Failed probes: $failures."
    if (!$activity) { Write-Warning 'The expected action was not observed. Repeat this phase in a new run.' }
    $observation = Read-Host 'Record any freezes or bursts, or press Enter to skip notes'
    [pscustomobject]@{
        Phase = $Phase.Name; StartQpcMs = $start; EndQpcMs = $end
        ActionObserved = $activity; ForegroundSamples = $activeSamples.Count
        ProbeP95Ms = $p95; ProbeFailures = $failures; ProcessCpuMs = [Math]::Round($cpuMs, 1)
        TextEvents = $textEventCount; LongestValueGapMs = $longestValueGap
        LargestValueStep = $largestValueStep; Observation = $observation
    }
}

$run = Join-Path $OutputDirectory ((Get-Date -Format 'yyyyMMdd-HHmmss') + '-' + [Guid]::NewGuid().ToString('N').Substring(0, 8))
$phases = @(
    @{ Name = 'idle'; Instruction = 'Keep the test window in the foreground without using it.' }
    @{ Name = 'resize-left'; Instruction = 'Drag the left edge rapidly back and forth with the Working Tree visible.' }
    @{ Name = 'resize-right'; Instruction = 'Repeat the same rapid drag with the right edge.' }
    @{ Name = 'move'; Instruction = 'Drag the main title bar back and forth on one monitor without resizing.' }
    @{ Name = 'key-repeat'; Instruction = 'Focus an empty input, switch to the English layout, and hold A from the start beep to the stop beep.' }
)
$modes = if ($Mode -eq 'Both') { @('Default', 'NoDirectComposition') } else { @($Mode) }
foreach ($backend in $modes) {
    $folder = Join-Path $run $backend
    [void](New-Item -ItemType Directory -Path $folder)
    $presentMon = $null
    $process = $null
    try {
        $launch = [Diagnostics.ProcessStartInfo]::new($exe)
        $launch.UseShellExecute = $false
        $launch.WorkingDirectory = Split-Path -LiteralPath $exe
        $launch.EnvironmentVariables['GITHALO_DB'] = Join-Path $folder 'workspace.sqlite3'
        [void]$launch.EnvironmentVariables.Remove('GPUI_DISABLE_DIRECT_COMPOSITION')
        if ($backend -eq 'NoDirectComposition') {
            $launch.EnvironmentVariables['GPUI_DISABLE_DIRECT_COMPOSITION'] = '1'
        }
        $process = [Diagnostics.Process]::Start($launch)
        $deadline = [Diagnostics.Stopwatch]::StartNew()
        do {
            if ($process.HasExited) { throw "GitHalo exited on startup with code $($process.ExitCode)." }
            $process.Refresh()
            $window = $process.MainWindowHandle
            if ($window -ne [IntPtr]::Zero) { break }
            Start-Sleep -Milliseconds 100
        } while ($deadline.Elapsed.TotalSeconds -lt 30)
        if ($window -eq [IntPtr]::Zero) { throw 'No main window appeared within 30 seconds.' }

        if ($PresentMonPath) {
            $frameCsv = Join-Path $folder 'frames.csv'
            $session = 'githalo-' + [Guid]::NewGuid().ToString('N')
            $pmArguments = '--process_id {0} --session_name {1} --terminate_on_proc_exit --no_console_stats --v2_metrics --qpc_time_ms --output_file "{2}"' -f $process.Id,$session,$frameCsv
            $presentMon = Start-Process -FilePath $PresentMonPath -ArgumentList $pmArguments -WindowStyle Hidden -PassThru
        }

        Write-Host "=== $backend ==="
        [void](Read-Host 'Open the same test repository and select a changed file in Working Tree, then press Enter')
        $results = [Collections.Generic.List[object]]::new()
        foreach ($phase in $phases) {
            $results.Add((Measure-Phase $process $window $phase $folder))
            [pscustomobject]@{
                Mode = $backend; ExePath = $exe; ProcessId = $process.Id; Phases = $results.ToArray()
            } | ConvertTo-Json -Depth 4 | Set-Content -Encoding UTF8 -LiteralPath (Join-Path $folder 'summary.json')
        }
    } finally {
        if ($process -and !$process.HasExited) {
            [void]$process.CloseMainWindow()
            if (!$process.WaitForExit(5000)) { $process.Kill(); $process.WaitForExit() }
        }
        if ($presentMon) {
            if (!$presentMon.WaitForExit(5000)) {
                $presentMon.Kill()
                $presentMon.WaitForExit()
                Write-Warning 'PresentMon was stopped and its CSV may be incomplete.'
            } elseif ($presentMon.ExitCode -ne 0 -or !(Test-Path -LiteralPath $frameCsv)) {
                Write-Warning 'PresentMon did not produce frame data. Check trace permissions and the console version.'
            }
        }
    }
}
Write-Host "Capture directory: $run"
