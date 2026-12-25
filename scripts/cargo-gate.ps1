# Runs cargo with at most 2 builds at a time across all agents on this machine.
# Usage: pwsh -File scripts/cargo-gate.ps1 test -p ruagent-hooks
# Slots are named mutexes, so a slot held by a killed process is released by the OS.
# Plain $args on purpose: a param() block with [Parameter] makes this an advanced
# script, and PowerShell then binds `-p` to the common parameter -PipelineVariable.
$CargoArgs = $args

$slots = 2
$env:CARGO_BUILD_JOBS = '2'

$held = $null
while (-not $held) {
    for ($i = 0; $i -lt $slots -and -not $held; $i++) {
        $m = New-Object System.Threading.Mutex($false, "ruagent-cargo-slot-$i")
        try {
            if ($m.WaitOne(500)) { $held = $m } else { $m.Dispose() }
        }
        catch [System.Threading.AbandonedMutexException] {
            $held = $m
        }
    }
}

$code = 1
try {
    & cargo @CargoArgs
    $code = $LASTEXITCODE
}
finally {
    $held.ReleaseMutex()
    $held.Dispose()
}
exit $code
