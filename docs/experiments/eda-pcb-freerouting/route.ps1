# Runs on Windows PowerShell 5.1 or PowerShell 7.
# Without -CliPath it downloads the pinned snapshot with the GitHub CLI.
[CmdletBinding()]
param(
    [Parameter(Mandatory)]
    [string]$DsnPath,
    # freerouting-cli.exe already extracted from the pinned ZIP; its digest is checked.
    [string]$CliPath
)

$ErrorActionPreference = 'Stop'
$inputSha = 'ee6bccb1c91d77035fbc07a37c9550b0066a006c983578505eaa761da0e8d554'
if ((Get-FileHash -LiteralPath $DsnPath).Hash -ne $inputSha) {
    throw 'Expected the synthetic DSN exported in NextEDA PR #70.'
}

$root = (New-Item -ItemType Directory -Path (
    Join-Path $env:TEMP ('nexteda-freerouting-' + [guid]::NewGuid().ToString('N'))
)).FullName
Write-Output "Evidence directory: $root"
$cliSha = 'f791bcb4cb13e60870cfc961dca659a6490fe560aba0429ed647442e2362a0d0'
if ($CliPath) {
    $cli = (Resolve-Path -LiteralPath $CliPath).Path
} else {
    $asset = 'freerouting-cli-SNAPSHOT-20261208_183500-windows-x64.zip'
    $manifest = 'freerouting-cli-SNAPSHOT-20261208_183500-checksums.txt'
    gh release download SNAPSHOT --repo freerouting/freerouting --dir $root --pattern $asset --pattern $manifest
    if ($LASTEXITCODE -ne 0) {
        throw 'Unable to download the pinned snapshot files.'
    }

    $zip = Join-Path $root $asset
    $checksums = Join-Path $root $manifest
    $assetSha = 'ea4e4ca6b8e6fc8fd54f176eb043ef1c6d4b4400b1b994164fea61e7e5eab973'
    $manifestSha = 'a5acec4a1da9dc5c7ca3090f504abcaccf1a53778bd289f3cfa8a8d7b4f2dff4'
    if ((Get-FileHash -LiteralPath $zip).Hash -ne $assetSha -or
        (Get-FileHash -LiteralPath $checksums).Hash -ne $manifestSha -or
        -not (Select-String -LiteralPath $checksums -Pattern "$assetSha *$asset" -SimpleMatch -Quiet)) {
        throw 'Snapshot or manifest digest mismatch.'
    }

    Expand-Archive -LiteralPath $zip -DestinationPath (Join-Path $root 'bin')
    $cli = Join-Path $root 'bin/freerouting-cli.exe'
}
if ((Get-FileHash -LiteralPath $cli).Hash -ne $cliSha) {
    throw 'freerouting-cli.exe digest mismatch.'
}
$userdata = (New-Item -ItemType Directory -Path (Join-Path $root 'router-data')).FullName
Copy-Item -LiteralPath $DsnPath -Destination (Join-Path $root 'input.dsn')
$argsOffline = @(
    '--feature_flags.offline_mode=true', '--gui.enabled=false',
    '--api_server.enabled=false', '--mcp_server.enabled=false',
    '--mcp_server.stdio=false', '--cli.daemon=none',
    "--user_data_path=$userdata", '--logging.console.level=DEBUG'
)

foreach ($run in @(
    @{ Name = 'version'; Options = @('--version'); TimeoutMs = 10000 }
    @{ Name = 'route'; Options = @('-de', 'input.dsn', '-do', 'route.ses'); TimeoutMs = 30000 }
)) {
    $start = [Diagnostics.ProcessStartInfo]::new($cli)
    $start.WorkingDirectory = $root
    $start.UseShellExecute = $false
    $start.CreateNoWindow = $true
    $start.RedirectStandardOutput = $true
    $start.RedirectStandardError = $true
    foreach ($name in @($start.Environment.Keys)) {
        if ($name.StartsWith('FREEROUTING__', [StringComparison]::OrdinalIgnoreCase)) {
            [void]$start.Environment.Remove($name)
        }
    }
    # ProcessStartInfo.ArgumentList does not exist on Windows PowerShell 5.1.
    $start.Arguments = (($argsOffline + $run.Options) | ForEach-Object {
        if ($_ -match '[\s"]') { '"' + ($_ -replace '"', '\"') + '"' } else { $_ }
    }) -join ' '

    $clock = [Diagnostics.Stopwatch]::StartNew()
    $proc = [Diagnostics.Process]::Start($start)
    try {
        $stdoutTask = $proc.StandardOutput.ReadToEndAsync()
        $stderrTask = $proc.StandardError.ReadToEndAsync()
        if (-not $proc.WaitForExit($run.TimeoutMs)) {
            $proc.Kill()
            throw "$($run.Name) timed out."
        }
        $clock.Stop()
        $stdout = $stdoutTask.GetAwaiter().GetResult()
        $stderr = $stderrTask.GetAwaiter().GetResult()
        [IO.File]::WriteAllText((Join-Path $root "$($run.Name).stdout.txt"), $stdout)
        [IO.File]::WriteAllText((Join-Path $root "$($run.Name).stderr.txt"), $stderr)
        Write-Output "$($run.Name) exit=$($proc.ExitCode) elapsed_ms=$($clock.ElapsedMilliseconds)"
        if ($proc.ExitCode -ne 0 -or $stderr) { throw "$($run.Name) failed. See stderr." }
        if ($run.Name -eq 'version' -and $stdout.Trim() -ne 'Freerouting 2.6.1-SNAPSHOT') {
            throw 'Expected the pinned Freerouting version.'
        }
    } finally {
        $proc.Dispose()
    }
}

# The log proves --user_data_path was honoured; freerouting.json must not be written.
$userFiles = @(Get-ChildItem -LiteralPath $userdata -Recurse -File | ForEach-Object { $_.Name })
if (-not $stdout.Contains('Offline mode is enabled; telemetry is disabled') -or
    $userFiles.Count -ne 1 -or $userFiles[0] -ne 'freerouting.log') {
    throw 'Expected offline startup with only freerouting.log in the user data directory.'
}
$ses = Get-FileHash -LiteralPath (Join-Path $root 'route.ses')
if ($ses.Hash -ne '272d2eb0a1b0c9818da2647fa836817974abefbd9719277c59b02cf9a280c24a') {
    throw 'The SES differs from the baseline routing of M0_LINK.'
}
$ses
