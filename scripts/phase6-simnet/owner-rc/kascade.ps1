<#
.SYNOPSIS
  KASCADE private Simnet developer test package: one command for setup, three-node start/stop,
  mining and the disposable test wallet.

.DESCRIPTION
  TEST ONLY. NOT A PUBLIC TESTNET. COINS HAVE NO VALUE. KEYS ARE STORED IN PLAIN TEXT.

  Runs entirely on this computer (127.0.0.1). Needs no Python, Rust or other installs:
  Windows PowerShell 5.1 (built into Windows 10/11) or PowerShell 7 is enough.

  Commands (run "kascade.cmd help" for this text):
    verify                 Check every file against SHA256SUMS and check the node's network profile
    wallets                Create the two disposable test wallets A and B (once) and show addresses
    warmup                 First run only: mine on the seed alone until difficulty settles near 5 BPS
    start                  Start seed, node-b, node-c and the miner (paying wallet A)
    status                 Show every node: DAA score, tip, peers, difficulty, and whether they agree
    balance [-Wallet a|b|kcadesim:...] [-Node seed|b|c]
    send -Amount N [-From a|b] [-To a|b|kcadesim:...] [-Node seed|b|c]
                           Sign and submit a transparent spend, then wait for it to settle on all nodes
    stop [-Hard]           Stop the miner and the nodes (clean shutdown; -Hard kills immediately)
    restart                stop then start
    desktop                Open the desktop wallet, if its zip was unpacked into .\wallet (see docs)
    logs [-Name seed|node-b|node-c|miner] [-Tail N]
    reset -Yes             Stop everything and delete all chain data, keys and logs in .\data
    selftest               Unattended end-to-end check (used by CI); writes data\selftest.json
#>
[CmdletBinding()]
param(
    [Parameter(Position = 0)]
    [string]$Command = "help",
    [string]$Wallet = "a",
    [string]$Node = "seed",
    [string]$From = "a",
    [string]$To = "b",
    [string]$Amount,
    [string]$Name = "seed",
    [int]$Tail = 40,
    [int]$Threads = 1,
    [int]$MaxWarmupMinutes = 120,
    [switch]$Hard,
    [switch]$Force,
    [switch]$NoMiner,
    [switch]$Yes
)

Set-StrictMode -Version 2.0
$ErrorActionPreference = "Stop"

$Root = $PSScriptRoot
$OnWindows = ($env:OS -eq "Windows_NT")
$Exe = ""
if ($OnWindows) { $Exe = ".exe" }
$Bin = Join-Path $Root "bin"
$Kaspad = Join-Path $Bin ("kaspad" + $Exe)
$Miner = Join-Path $Bin ("kascade-miner" + $Exe)
$TestWallet = Join-Path $Bin ("kcade-simnet-testwallet" + $Exe)
$ProfileFile = Join-Path $Root "native-pow.json"
$Data = Join-Path $Root "data"
$Keys = Join-Path $Data "keys"
$Logs = Join-Path $Data "logs"
$Run = Join-Path $Data "run"
$WarmupMarker = Join-Path $Data "warmup.json"
$script:UncleanStops = @()

# Fixed loopback layout. The desktop wallet only talks to JSON wRPC on 127.0.0.1:18850, so the seed
# serves it there; the followers serve JSON wRPC on gRPC port + 2.
$Nodes = [ordered]@{
    "seed"   = @{ Rpc = 19110; P2p = "127.0.0.1:19111"; Json = 18850; Peer = $null }
    "node-b" = @{ Rpc = 19210; P2p = "127.0.0.1:19211"; Json = 19212; Peer = "127.0.0.1:19111" }
    "node-c" = @{ Rpc = 19310; P2p = "127.0.0.1:19311"; Json = 19312; Peer = "127.0.0.1:19111" }
}

# The effective profile every node must report before it is allowed to run.
$ExpectedProfile = [ordered]@{
    network_id = "simnet"; target_time_per_block_ms = 200; skip_proof_of_work = $false
    shielded_coinbase = $false; dns_seeding_enabled = $false; grpc_enabled = $true; unsafe_rpc_enabled = $false
    configured_genesis_hash = "03d59853a822dfc64309e0a46a569936a972dc366ff38c57d3f5aa97515b9091"
}

function File-Sha256([string]$Path) {
    $stream = [IO.File]::OpenRead($Path)
    try {
        $algorithm = [Security.Cryptography.SHA256]::Create()
        try {
            return [BitConverter]::ToString($algorithm.ComputeHash($stream)).Replace("-", "").ToLowerInvariant()
        } finally { $algorithm.Dispose() }
    } finally { $stream.Dispose() }
}

function Say([string]$Text) { Write-Host "[kascade] $Text" }
function Fail([string]$Text) { throw "[kascade] ERROR: $Text" }

function Banner {
    Write-Host "==================================================================" -ForegroundColor Yellow
    Write-Host " KASCADE PRIVATE SIMNET - TEST ONLY - NOT A PUBLIC NETWORK" -ForegroundColor Yellow
    Write-Host " Coins here have no value. Test keys are plain text. Loopback only." -ForegroundColor Yellow
    Write-Host "==================================================================" -ForegroundColor Yellow
}

function Ensure-Dirs { foreach ($d in @($Data, $Keys, $Logs, $Run)) { if (-not (Test-Path $d)) { New-Item -ItemType Directory -Path $d | Out-Null } } }

function Quote-Arg([string]$Value) {
    # Windows command-line quoting (also understood by .NET on Linux/macOS).
    if ($Value -notmatch '[\s"]') { return $Value }
    $escaped = $Value -replace '(\\*)"', '$1$1\"'
    $escaped = $escaped -replace '(\\+)$', '$1$1'
    return '"' + $escaped + '"'
}

function Clear-DaemonEnvironment {
    # kaspad reads KASPAD_* variables as options; never let them change the packaged profile.
    Get-ChildItem env: | Where-Object { $_.Name -like "KASPAD_*" } | ForEach-Object { Remove-Item ("env:" + $_.Name) }
}

function Node-Args([string]$NodeName, [switch]$Inspect) {
    $n = $Nodes[$NodeName]
    $list = @("--simnet", "--nodnsseed", "--disable-upnp", "--override-params-file=$ProfileFile",
        "--listen=$($n.P2p)", "--rpclisten=127.0.0.1:$($n.Rpc)", "--rpclisten-json=127.0.0.1:$($n.Json)",
        "--appdir=$(Join-Path $Data $NodeName)", "--utxoindex", "--perf-metrics", "--perf-metrics-interval-sec=5")
    if ($null -eq $n.Peer) {
        # The seed is the only peerless node and the only mining target. It may mine on a stale tip
        # (after warm-up or a long pause); followers only ever connect to it.
        $list += @("--outpeers=0", "--enable-unsynced-mining")
    } else {
        $list += @("--connect=$($n.Peer)")
    }
    if ($Inspect) { $list += "--inspect-network-profile" }
    return $list
}

function Invoke-Native([string]$Path, [string[]]$Arguments, [int[]]$Allowed = @(0)) {
    $quoted = ($Arguments | ForEach-Object { Quote-Arg $_ }) -join " "
    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = $Path
    $psi.Arguments = $quoted
    $psi.UseShellExecute = $false
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    $psi.CreateNoWindow = $true
    $p = [System.Diagnostics.Process]::Start($psi)
    $errTask = $p.StandardError.ReadToEndAsync()
    $out = $p.StandardOutput.ReadToEnd()
    $p.WaitForExit()
    $err = $errTask.Result
    return [pscustomobject]@{ Code = $p.ExitCode; Out = $out; Err = $err; Ok = ($Allowed -contains $p.ExitCode) }
}

function Wallet([string[]]$Arguments, [int[]]$Allowed = @(0)) {
    $r = Invoke-Native $TestWallet $Arguments $Allowed
    if (-not $r.Ok) { Fail "test wallet $($Arguments[0]) exited $($r.Code): $($r.Err.Trim()) $($r.Out.Trim())" }
    return $r
}

function Node-Info([string]$NodeName) {
    $r = Invoke-Native $TestWallet @("info", "--rpc", "127.0.0.1:$($Nodes[$NodeName].Rpc)") @(0, 1, 2, 3, 4, 5, 6)
    if ($r.Code -ne 0) { return $null }
    return ($r.Out | ConvertFrom-Json)
}

function Pid-File([string]$ProcName) { return (Join-Path $Run "$ProcName.pid") }

function Expected-Executable([string]$ProcName) {
    if ($ProcName -eq "miner") { return $Miner }
    if ($Nodes.Contains($ProcName)) { return $Kaspad }
    Fail "unknown managed process '$ProcName'"
}

function Get-Running([string]$ProcName) {
    $file = Pid-File $ProcName
    if (-not (Test-Path $file)) { return $null }
    try { $token = Get-Content $file -Raw | ConvertFrom-Json } catch { Fail "invalid process identity file: $file" }
    if ($token -isnot [pscustomobject]) { Fail "invalid process identity file: $file" }
    $fields = @($token.PSObject.Properties.Name)
    foreach ($field in @("pid", "start_time_utc_ticks", "executable")) {
        if ($fields -notcontains $field) { Fail "invalid process identity file: $file" }
    }
    $id = 0
    $startTicks = [long]0
    if (-not [int]::TryParse([string]$token.pid, [ref]$id) -or $id -le 0 -or
        -not [long]::TryParse([string]$token.start_time_utc_ticks, [ref]$startTicks) -or $startTicks -le 0) {
        Fail "invalid process identity file: $file"
    }
    $expected = [IO.Path]::GetFullPath((Expected-Executable $ProcName))
    if (-not [string]::Equals([string]$token.executable, $expected, [StringComparison]::OrdinalIgnoreCase)) {
        Fail "process identity file names an unexpected executable: $file"
    }
    $p = Get-Process -Id $id -ErrorAction SilentlyContinue
    if ($null -eq $p) { Remove-Item $file -Force; return $null }
    try {
        $actual = [IO.Path]::GetFullPath($p.Path)
        $actualStartTicks = $p.StartTime.ToUniversalTime().Ticks
    } catch { Fail "cannot verify process identity for $ProcName (pid $id); refusing to stop it" }
    if (-not [string]::Equals($actual, $expected, [StringComparison]::OrdinalIgnoreCase) -or
        $actualStartTicks -ne $startTicks) {
        Write-Warning "$ProcName identity file is stale (pid $id belongs to a different process); refusing to stop it"
        Remove-Item $file -Force
        return $null
    }
    return $p
}

function Start-Background([string]$ProcName, [string]$Path, [string[]]$Arguments) {
    if (Get-Running $ProcName) { Say "$ProcName already running"; return }
    Ensure-Dirs
    Clear-DaemonEnvironment
    $quoted = ($Arguments | ForEach-Object { Quote-Arg $_ }) -join " "
    $out = Join-Path $Logs "$ProcName.out.log"
    $err = Join-Path $Logs "$ProcName.err.log"
    $params = @{ FilePath = $Path; ArgumentList = $quoted; RedirectStandardOutput = $out; RedirectStandardError = $err; PassThru = $true }
    if ($OnWindows) { $params["WindowStyle"] = "Hidden" }
    $p = Start-Process @params
    $token = [ordered]@{
        pid = $p.Id
        start_time_utc_ticks = $p.StartTime.ToUniversalTime().Ticks
        executable = [IO.Path]::GetFullPath($Path)
    }
    $token | ConvertTo-Json -Compress | Set-Content -Path (Pid-File $ProcName)
    Say "started $ProcName (pid $($p.Id)), logs in data\logs\$ProcName.*.log"
}

function Wait-Until([scriptblock]$Check, [int]$Seconds, [string]$What) {
    $deadline = (Get-Date).AddSeconds($Seconds)
    while ((Get-Date) -lt $deadline) {
        $v = & $Check
        if ($v) { return $v }
        Start-Sleep -Milliseconds 500
    }
    Fail "timed out after $Seconds s waiting for $What"
}

function Test-Tcp([string]$Endpoint) {
    $hostPart, $portPart = $Endpoint.Split(":")
    $c = New-Object System.Net.Sockets.TcpClient
    try { $c.Connect($hostPart, [int]$portPart); return $true } catch { return $false } finally { $c.Close() }
}

function Send-ConsoleBreak([int]$ProcessId) {
    # Deliver Ctrl+C to a hidden console process from a helper process, so kaspad shuts down cleanly.
    $helper = @"
Add-Type -Namespace K -Name C -MemberDefinition '
[DllImport("kernel32.dll")] public static extern bool FreeConsole();
[DllImport("kernel32.dll")] public static extern bool AttachConsole(uint id);
[DllImport("kernel32.dll")] public static extern bool SetConsoleCtrlHandler(System.IntPtr h, bool add);
[DllImport("kernel32.dll")] public static extern bool GenerateConsoleCtrlEvent(uint ev, uint group);'
[K.C]::FreeConsole() | Out-Null
if (-not [K.C]::AttachConsole($ProcessId)) { exit 3 }
[K.C]::SetConsoleCtrlHandler([System.IntPtr]::Zero, `$true) | Out-Null
if (-not [K.C]::GenerateConsoleCtrlEvent(0, 0)) { exit 4 }
Start-Sleep -Milliseconds 500
exit 0
"@
    $shell = (Get-Process -Id $PID).Path
    $p = Start-Process -FilePath $shell -ArgumentList @("-NoProfile", "-NonInteractive", "-Command", $helper) -WindowStyle Hidden -PassThru -Wait
    return ($p.ExitCode -eq 0)
}

function Stop-One([string]$ProcName, [switch]$Kill) {
    $p = Get-Running $ProcName
    if ($null -eq $p) { return }
    if ($Kill) {
        $p.Kill()
        Say "killed $ProcName"
    } else {
        $sent = $false
        if ($OnWindows) { $sent = Send-ConsoleBreak $p.Id } else { & /bin/kill -s INT $p.Id; $sent = ($LASTEXITCODE -eq 0) }
        if (-not $sent -or -not $p.WaitForExit(90000)) {
            Write-Warning "$ProcName did not stop cleanly within 90 s; killing it (the node recovers its database on next start)"
            $script:UncleanStops += $ProcName
            try { $p.Kill() } catch { if (-not $p.HasExited) { throw } }
        } else {
            Say "stopped $ProcName cleanly"
        }
    }
    $null = $p.WaitForExit(15000)
    Remove-Item (Pid-File $ProcName) -Force -ErrorAction SilentlyContinue
}

function Key-Path([string]$Label) { return (Join-Path $Keys "wallet-$($Label.ToLower()).json") }

function Resolve-Address([string]$Value) {
    if ($Value -like "kcadesim:*") { return $Value }
    if ($Value -like "*:*") { Fail "only kcadesim: addresses belong to this network (got '$Value')" }
    $key = Key-Path $Value
    if (-not (Test-Path $key)) { Fail "wallet '$Value' does not exist; run: kascade.cmd wallets" }
    return ((Wallet @("address", "--key", $key)).Out | ConvertFrom-Json).address
}

function Resolve-Node([string]$Value) {
    $v = $Value.ToLower()
    if ($v -eq "b") { $v = "node-b" }
    if ($v -eq "c") { $v = "node-c" }
    if (-not $Nodes.Contains($v)) { Fail "unknown node '$Value' (use seed, b or c)" }
    return $v
}

# ---------------------------------------------------------------------------------------- commands

function Cmd-Verify {
    $sums = Join-Path $Root "SHA256SUMS"
    if (-not (Test-Path $sums)) { Fail "SHA256SUMS is missing; use only the files from one verified package" }
    $bad = 0; $count = 0
    foreach ($line in Get-Content $sums) {
        if (-not $line.Trim()) { continue }
        $hash, $file = $line -split "  ", 2
        $path = Join-Path $Root ($file -replace "/", [IO.Path]::DirectorySeparatorChar)
        $count++
        if (-not (Test-Path $path)) { Write-Warning "missing: $file"; $bad++; continue }
        if ((File-Sha256 $path) -ne $hash) { Write-Warning "digest mismatch: $file"; $bad++ }
    }
    if ($bad) { Fail "$bad of $count files failed verification; do not run this package" }
    Say "all $count files match SHA256SUMS"
    foreach ($n in $Nodes.Keys) {
        $r = Invoke-Native $Kaspad (Node-Args $n -Inspect)
        if ($r.Code -ne 0) { Fail "kaspad could not report its profile: $($r.Err.Trim())" }
        $profileJson = $r.Out | ConvertFrom-Json
        foreach ($k in $ExpectedProfile.Keys) {
            if ($profileJson.$k -ne $ExpectedProfile[$k]) { Fail "$n effective profile $k=$($profileJson.$k), expected $($ExpectedProfile[$k])" }
        }
    }
    Say "node profile: simnet, 200 ms target (5 BPS), native PoW, transparent coinbase, no DNS seeding, no unsafe RPC"
    Say "genesis: $($profileJson.configured_genesis_hash)"
}

function Cmd-Wallets {
    Ensure-Dirs
    foreach ($label in @("a", "b")) {
        $key = Key-Path $label
        if (-not (Test-Path $key)) {
            $null = Wallet @("keygen", "--out", $key)
            Say "created disposable wallet $($label.ToUpper()) at data\keys\wallet-$label.json"
        }
        Say ("wallet {0}: {1}" -f $label.ToUpper(), (Resolve-Address $label))
    }
}

function Sample-Rate([string]$NodeName, [int]$Seconds) {
    $first = Node-Info $NodeName
    if ($null -eq $first) { Fail "$NodeName RPC is not reachable" }
    $t0 = Get-Date
    Start-Sleep -Seconds $Seconds
    $last = Node-Info $NodeName
    if ($null -eq $last) { Fail "$NodeName RPC is not reachable" }
    $elapsed = ((Get-Date) - $t0).TotalSeconds
    return [pscustomobject]@{
        seconds = [math]::Round($elapsed, 1)
        daa_per_second = [math]::Round(($last.virtual_daa_score - $first.virtual_daa_score) / $elapsed, 3)
        difficulty = $last.difficulty
        virtual_daa_score = $last.virtual_daa_score
    }
}

function Start-Node([string]$NodeName) {
    $n = $Nodes[$NodeName]
    if ($n.Peer) { $null = Wait-Until { Test-Tcp $n.Peer } 90 "the seed P2P listener" }
    $r = Invoke-Native $Kaspad (Node-Args $NodeName -Inspect)
    if ($r.Code -ne 0) { Fail "$NodeName profile check failed: $($r.Err.Trim())" }
    Start-Background $NodeName $Kaspad (Node-Args $NodeName)
    $null = Wait-Until {
        $p = Get-Running $NodeName
        if ($null -eq $p) { Fail "$NodeName exited during startup; see: kascade.cmd logs -Name $NodeName" }
        Node-Info $NodeName
    } 120 "$NodeName RPC"
}

function Start-Miner {
    $address = Resolve-Address "a"
    Start-Background "miner" $Miner @("--rpc-server", "127.0.0.1:$($Nodes['seed'].Rpc)", "--mining-address", $address, "--threads", "$Threads")
}

function Cmd-Warmup {
    if (Test-Path $WarmupMarker) { Say "warm-up already done ($WarmupMarker); delete it to repeat"; return }
    Cmd-Wallets
    Start-Node "seed"
    Start-Miner
    Say "warming up difficulty: the rate starts above 5 blocks per second and settles toward 5 as"
    Say "difficulty adjusts. About 10 minutes on the kcade-simnet-v1 genesis (longer on slow or very fast PCs)."
    $history = @(); $inBand = 0; $previous = $null
    $deadline = (Get-Date).AddMinutes($MaxWarmupMinutes)
    while ($inBand -lt 3) {
        if ((Get-Date) -gt $deadline) { Cmd-Stop; Fail "difficulty did not settle near 5 BPS within $MaxWarmupMinutes minutes" }
        $s = Sample-Rate "seed" 60
        $history += $s
        $settling = ($null -eq $previous) -or ($s.difficulty -ge $previous * 0.985)
        $previous = $s.difficulty
        if ($s.daa_per_second -ge 4.0 -and $s.daa_per_second -le 6.5 -and $settling) { $inBand++ } else { $inBand = 0 }
        Say ("warm-up: {0} DAA/s, difficulty {1:N0}, in-band windows {2}/3" -f $s.daa_per_second, $s.difficulty, $inBand)
    }
    Stop-One "miner" -Kill
    Stop-One "seed"
    $summary = [pscustomobject]@{ completed_utc = (Get-Date).ToUniversalTime().ToString("o"); minutes = [math]::Round(($history | Measure-Object seconds -Sum).Sum / 60, 1); history = $history }
    $summary | ConvertTo-Json -Depth 4 | Set-Content -Path $WarmupMarker
    Say "warm-up complete in $($summary.minutes) minutes. Next: kascade.cmd start"
}

function Cmd-Start {
    if (-not (Test-Path $WarmupMarker) -and -not $Force) { Fail "run 'kascade.cmd warmup' first (or pass -Force to start on minimum difficulty)" }
    Cmd-Wallets
    foreach ($n in $Nodes.Keys) { Start-Node $n }
    $null = Wait-Until { $i = Node-Info "seed"; if ($i -and @($i.peers).Count -ge 2) { $i } } 120 "both followers to connect to the seed"
    if (-not $NoMiner) { Start-Miner }
    Say "network running. Check it with: kascade.cmd status"
}

function Cmd-Status {
    $rows = @()
    foreach ($n in $Nodes.Keys) {
        $p = Get-Running $n
        $i = Node-Info $n
        if ($null -eq $i) {
            $rows += [pscustomobject]@{ node = $n; process = $(if ($p) { "pid $($p.Id)" } else { "stopped" }); rpc = "unreachable"; daa_score = ""; sink = ""; peers = ""; difficulty = ""; synced = "" }
        } else {
            $rows += [pscustomobject]@{ node = $n; process = $(if ($p) { "pid $($p.Id)" } else { "external" }); rpc = "127.0.0.1:$($Nodes[$n].Rpc)"; daa_score = $i.virtual_daa_score; sink = $i.sink.Substring(0, 16); peers = @($i.peers).Count; difficulty = [math]::Round($i.difficulty, 0); synced = $i.is_synced }
        }
    }
    $rows | Format-Table -AutoSize | Out-String -Width 200 | Write-Host
    $m = Get-Running "miner"
    Say ("miner: {0}" -f $(if ($m) { "running (pid $($m.Id)), paying wallet A" } else { "stopped" }))
    $live = $rows | Where-Object { $_.rpc -ne "unreachable" }
    if (@($live).Count -gt 1) {
        $spread = ($live | Measure-Object daa_score -Maximum -Minimum)
        Say ("DAA score spread across nodes: {0} (small while mining is normal; 0 when idle)" -f ($spread.Maximum - $spread.Minimum))
    }
    if (Test-Path $WarmupMarker) { Say "warm-up: done" } else { Say "warm-up: not done (run: kascade.cmd warmup)" }
}

function Cmd-Balance {
    $address = Resolve-Address $Wallet
    $n = Resolve-Node $Node
    $r = Wallet @("balance", "--rpc", "127.0.0.1:$($Nodes[$n].Rpc)", "--address", $address, "--profile", $ProfileFile)
    Write-Host $r.Out.Trim()
}

function Cmd-Send {
    if (-not $Amount) { Fail "give -Amount (KCADE test units, e.g. -Amount 100)" }
    $n = Resolve-Node $Node
    $key = Key-Path $From
    if (-not (Test-Path $key)) { Fail "wallet '$From' does not exist; run: kascade.cmd wallets" }
    $toAddress = Resolve-Address $To
    $r = Wallet @("send", "--rpc", "127.0.0.1:$($Nodes[$n].Rpc)", "--key", $key, "--to", $toAddress, "--amount", $Amount, "--profile", $ProfileFile) @(0, 2, 3, 4, 5)
    if ($r.Code -ne 0) {
        $why = @{ 2 = "invalid input"; 3 = "node RPC unavailable"; 4 = "not enough mature funds (coinbase needs 500 DAA, about 100 s)"; 5 = "node rejected the transaction" }[$r.Code]
        Fail "send refused ($why): $($r.Err.Trim())"
    }
    $sent = $r.Out | ConvertFrom-Json
    Write-Host $r.Out.Trim()
    foreach ($other in $Nodes.Keys) {
        if (-not (Node-Info $other)) { continue }
        $null = Wallet @("wait", "--rpc", "127.0.0.1:$($Nodes[$other].Rpc)", "--txid", $sent.txid, "--address", $toAddress, "--confirmations", "10", "--timeout-secs", "180")
        Say "settled on $other with 10 confirmations"
    }
    return $sent
}

function Cmd-Stop {
    Stop-One "miner" -Kill
    foreach ($n in @("node-c", "node-b", "seed")) { Stop-One $n -Kill:$Hard }
    Say "all stopped"
}

function Cmd-Logs {
    foreach ($suffix in @("out", "err")) {
        $f = Join-Path $Logs "$Name.$suffix.log"
        if (Test-Path $f) { Write-Host "---- $f"; Get-Content $f -Tail $Tail | Write-Host }
    }
    $nodeDir = Join-Path $Data $Name
    if (Test-Path $nodeDir) { Get-ChildItem $nodeDir -Directory | ForEach-Object { $l = Join-Path $_.FullName "logs"; if (Test-Path $l) { Say "node log files: $l" } } }
}

function Cmd-Desktop {
    $exe = Get-ChildItem -Path (Join-Path $Root "wallet") -Recurse -Filter "kascade-wallet.exe" -ErrorAction SilentlyContinue | Select-Object -First 1
    if ($null -eq $exe) { Fail "desktop wallet not found. Unzip kascade-wallet-simnet-test-win-x64.zip into the 'wallet' folder of this package (see docs\MINING-AND-WALLET.md)" }
    if (-not (Node-Info "seed")) { Fail "start the network first (kascade.cmd start); the desktop wallet connects to the seed on ws://127.0.0.1:18850" }
    Start-Process -FilePath $exe.FullName -WorkingDirectory $exe.DirectoryName | Out-Null
    Say "opened $($exe.FullName). In the wallet: Network > Simnet test wallet. Its test key is lost when the app closes."
}

function Assert-ResetEntry([string]$Path, [string]$DataRoot) {
    $full = [IO.Path]::GetFullPath($Path)
    $base = [IO.Path]::GetFullPath($DataRoot)
    $comparison = $(if ($OnWindows) { [StringComparison]::OrdinalIgnoreCase } else { [StringComparison]::Ordinal })
    if (-not [string]::Equals($full, $base, $comparison) -and
        -not $full.StartsWith($base + [IO.Path]::DirectorySeparatorChar, $comparison)) {
        Fail "reset path escapes this package's data directory: $full"
    }
    $entry = Get-Item -LiteralPath $full -Force -ErrorAction Stop
    if ($entry.Attributes -band [IO.FileAttributes]::ReparsePoint) {
        Fail "reset refuses a junction or symbolic link: $full"
    }
    return $entry
}

function Assert-ResetTree([string]$Path, [string]$DataRoot) {
    $entry = Assert-ResetEntry $Path $DataRoot
    if ($entry.PSIsContainer) {
        foreach ($child in @(Get-ChildItem -LiteralPath $entry.FullName -Force -ErrorAction Stop)) {
            Assert-ResetTree $child.FullName $DataRoot
        }
    }
}

function Remove-ResetTree([string]$Path, [string]$DataRoot) {
    $entry = Assert-ResetEntry $Path $DataRoot
    if ($entry.PSIsContainer) {
        foreach ($child in @(Get-ChildItem -LiteralPath $entry.FullName -Force -ErrorAction Stop)) {
            Remove-ResetTree $child.FullName $DataRoot
        }
    }
    Remove-Item -LiteralPath $entry.FullName -Force -ErrorAction Stop
}

function Cmd-Reset {
    if (-not $Yes) { Fail "this deletes all chain data, test keys and logs in $Data. Re-run with -Yes to confirm" }
    $expected = [IO.Path]::GetFullPath((Join-Path $Root "data"))
    $actual = [IO.Path]::GetFullPath($Data)
    $comparison = $(if ($OnWindows) { [StringComparison]::OrdinalIgnoreCase } else { [StringComparison]::Ordinal })
    if (-not [string]::Equals($expected, $actual, $comparison)) { Fail "reset data path is not the package data directory" }
    if ((Get-Item -LiteralPath $Root -Force -ErrorAction Stop).Attributes -band [IO.FileAttributes]::ReparsePoint) {
        Fail "reset refuses a package root junction or symbolic link"
    }
    if (Test-Path -LiteralPath $Data) { Assert-ResetTree $Data $expected }
    Cmd-Stop
    if (Test-Path -LiteralPath $Data) { Remove-ResetTree $Data $expected }
    Say "deleted $Data"
}

function Cmd-Selftest {
    # Unattended end-to-end check of this package's scripts on this machine.
    $report = [ordered]@{ started_utc = (Get-Date).ToUniversalTime().ToString("o"); steps = @() }
    function Step([string]$StepName, [bool]$Ok, $Detail) {
        $report.steps += [pscustomobject]@{ step = $StepName; ok = $Ok; detail = $Detail }
        $report | ConvertTo-Json -Depth 6 | Set-Content (Join-Path $Data "selftest.json")
        Say ("{0} {1}" -f $(if ($Ok) { "PASS" } else { "FAIL" }), $StepName)
        if (-not $Ok) { Cmd-Stop; Fail "selftest step failed: $StepName" }
    }
    Ensure-Dirs
    Cmd-Verify; Step "01_verify_package_and_profile" $true $null
    Cmd-Wallets; Step "02_wallets" ((Resolve-Address "a") -like "kcadesim:*" -and (Resolve-Address "b") -like "kcadesim:*") $null
    Cmd-Warmup; Step "03_warmup_near_5_bps" (Test-Path $WarmupMarker) (Get-Content $WarmupMarker -Raw | ConvertFrom-Json).minutes
    Cmd-Start
    $peers = @((Node-Info "seed").peers).Count
    Step "04_three_nodes_started_and_connected" ($peers -ge 2) $peers
    $rate = Sample-Rate "seed" 120
    Step "05_mining_near_5_bps" ($rate.daa_per_second -ge 3.5 -and $rate.daa_per_second -le 7.0) $rate
    $null = Wait-Until { $b = (Wallet @("balance", "--rpc", "127.0.0.1:19110", "--address", (Resolve-Address "a"), "--profile", $ProfileFile)).Out | ConvertFrom-Json; if ($b.mature_kazmi -ge 200000000) { $b } } 600 "wallet A mature balance"
    $before = (Wallet @("balance", "--rpc", "127.0.0.1:19210", "--address", (Resolve-Address "b"), "--profile", $ProfileFile)).Out | ConvertFrom-Json
    $script:Amount = "1"; $script:From = "a"; $script:To = "b"; $script:Node = "c"
    $sent = Cmd-Send
    $after = (Wallet @("balance", "--rpc", "127.0.0.1:19210", "--address", (Resolve-Address "b"), "--profile", $ProfileFile)).Out | ConvertFrom-Json
    Step "06_send_a_to_b_settled_on_all_nodes" (($after.total_kazmi - $before.total_kazmi) -eq 100000000) @{ txid = $sent.txid; before = $before.total_kazmi; after = $after.total_kazmi }
    Cmd-Stop
    Step "07_clean_stop" ($null -eq (Get-Running "seed") -and $null -eq (Get-Running "node-b") -and $null -eq (Get-Running "node-c") -and @($script:UncleanStops).Count -eq 0) @{ unclean = $script:UncleanStops }
    $script:NoMiner = $true
    Cmd-Start
    $agree = Wait-Until { $i = @($Nodes.Keys | ForEach-Object { Node-Info $_ }); if (@($i | Select-Object -ExpandProperty sink -Unique).Count -eq 1 -and @($i).Count -eq 3) { $i[0] } } 180 "nodes to agree after restart"
    $restarted = (Wallet @("balance", "--rpc", "127.0.0.1:19310", "--address", (Resolve-Address "b"), "--profile", $ProfileFile)).Out | ConvertFrom-Json
    Step "08_restart_preserves_chain_and_balance" ($restarted.total_kazmi -eq $after.total_kazmi -and $agree.virtual_daa_score -ge $rate.virtual_daa_score) @{ daa = $agree.virtual_daa_score; b_total = $restarted.total_kazmi }
    $script:Hard = $true
    Cmd-Stop
    $report.finished_utc = (Get-Date).ToUniversalTime().ToString("o")
    $report | ConvertTo-Json -Depth 6 | Set-Content (Join-Path $Data "selftest.json")
    Say "SELFTEST PASSED"
}

Banner
try {
switch ($Command.ToLower()) {
    "verify" { Cmd-Verify }
    "wallets" { Cmd-Wallets }
    "warmup" { Cmd-Warmup }
    "start" { Cmd-Start }
    "status" { Cmd-Status }
    "balance" { Cmd-Balance }
    "send" { $null = Cmd-Send }
    "stop" { Cmd-Stop }
    "restart" { Cmd-Stop; Cmd-Start }
    "logs" { Cmd-Logs }
    "desktop" { Cmd-Desktop }
    "reset" { Cmd-Reset }
    "selftest" { Cmd-Selftest }
    default { Get-Help $PSCommandPath -Detailed | Out-String -Width 200 | Write-Host }
}
} catch {
    Write-Host $_.Exception.Message -ForegroundColor Red
    exit 1
}
