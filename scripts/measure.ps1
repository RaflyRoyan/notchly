# Measures a running app: private working set, idle CPU, and .exe size.
# Child processes are included, so WebView2 based apps are counted in full.
param(
    [Parameter(Mandatory)][string]$ProcessName,
    [int]$IdleSeconds = 300,
    # Child programs the app only launched, such as devenv.exe. Their children are skipped too.
    [string[]]$Exclude = @()
)

$ErrorActionPreference = 'Stop'
$cpuSampleSeconds = 60
$exeName = ($ProcessName -replace '\.exe$', '') + '.exe'

function Get-ProcessTree {
    $all = @(Get-CimInstance Win32_Process)
    $tree = @{}
    $queue = [System.Collections.Queue]::new()
    foreach ($p in $all | Where-Object Name -eq $exeName) {
        $tree[$p.ProcessId] = $p
        $queue.Enqueue($p)
    }
    if ($tree.Count -eq 0) { throw "Process '$exeName' is not running." }
    while ($queue.Count) {
        $parent = $queue.Dequeue()
        foreach ($child in $all) {
            # The creation date check rejects reused parent process ids.
            if ($child.ParentProcessId -eq $parent.ProcessId -and
                $Exclude -notcontains $child.Name -and
                -not $tree.ContainsKey($child.ProcessId) -and
                $child.CreationDate -ge $parent.CreationDate) {
                $tree[$child.ProcessId] = $child
                $queue.Enqueue($child)
            }
        }
    }
    $tree
}

# CPU time of a process in seconds (the source unit is 100 ns).
function Get-CpuSeconds($process) {
    ($process.KernelModeTime + $process.UserModeTime) / 1e7
}

$null = Get-ProcessTree
Start-Sleep -Seconds $IdleSeconds

$before = Get-ProcessTree
$clock = [System.Diagnostics.Stopwatch]::StartNew()
Start-Sleep -Seconds $cpuSampleSeconds
$after = Get-ProcessTree
$elapsed = $clock.Elapsed.TotalSeconds

$cpuSeconds = 0.0
foreach ($id in $after.Keys) {
    $cpuSeconds += Get-CpuSeconds $after[$id]
    if ($before.ContainsKey($id)) { $cpuSeconds -= Get-CpuSeconds $before[$id] }
}
$cores = (Get-CimInstance Win32_ComputerSystem).NumberOfLogicalProcessors

$privateBytes = (Get-CimInstance Win32_PerfRawData_PerfProc_Process |
    Where-Object { $after.ContainsKey([uint32]$_.IDProcess) } |
    Measure-Object WorkingSetPrivate -Sum).Sum

$root = $after.Values | Where-Object Name -eq $exeName | Select-Object -First 1

'Processes : {0}' -f $after.Count
'RAM (MB)  : {0:N2}' -f ($privateBytes / 1MB)
'CPU (%)   : {0:N4}' -f ($cpuSeconds / $elapsed / $cores * 100)
'EXE (MB)  : {0:N2}' -f ((Get-Item $root.ExecutablePath).Length / 1MB)
