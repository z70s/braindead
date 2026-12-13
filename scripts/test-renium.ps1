# Run against an extracted Windows release with rbx on PATH.
param(
    [Parameter(Mandatory = $true)]
    [string] $PackageDir
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$package = (Resolve-Path -LiteralPath $PackageDir).ProviderPath
$cli = Join-Path $package 'braindead.exe'
$rbx = (Get-Command rbx.exe -CommandType Application).Source
foreach ($file in @('braindead.exe', 'renium-plugin.json', 'AGENTS.md')) {
    if (-not (Test-Path -LiteralPath (Join-Path $package $file) -PathType Leaf)) {
        throw "Missing $file in $package"
    }
}

function Invoke-SmokeCommand([string] $Program, [string[]] $Arguments) {
    $output = & $Program @Arguments
    if ($LASTEXITCODE -ne 0) {
        throw "$Program $Arguments failed with exit code $LASTEXITCODE. $output"
    }
    return ($output -join "`n")
}

function Invoke-SmokeJson([string] $Program, [string[]] $Arguments) {
    $output = Invoke-SmokeCommand $Program $Arguments
    if ([string]::IsNullOrWhiteSpace($output)) { throw "No output from $Program $Arguments" }
    return (ConvertFrom-Json -InputObject $output)
}

$oldPluginHome = $env:RENIUM_PLUGIN_HOME
$oldMemoryHome = $env:BRAINDEAD_HOME
$temporary = [System.IO.Path]::GetFullPath([System.IO.Path]::GetTempPath())
$name = 'braindead-smoke-' + [guid]::NewGuid().ToString('N')
$sandbox = (New-Item -ItemType Directory -Path (Join-Path $temporary $name)).FullName
try {
    $env:RENIUM_PLUGIN_HOME = Join-Path $sandbox 'plugins'
    $env:BRAINDEAD_HOME = Join-Path $sandbox 'memory'
    $first = Join-Path $sandbox 'Game A'
    $second = Join-Path $sandbox 'Game B'
    $config = Join-Path $first 'renium.project.jsonc'
    $null = Invoke-SmokeCommand $rbx @('plugin', 'install', $package)
    foreach ($game in @($first, $second)) {
        $null = Invoke-SmokeCommand $rbx @('init', $game)
    }
    Push-Location -LiteralPath $second
    try {
        $selected = @('--project', $config, 'braindead')
        $null = Invoke-SmokeJson $rbx ($selected + 'init')
        $null = Invoke-SmokeJson $cli @('--root', $second, '--json', 'init')

        $shared = Invoke-SmokeJson $rbx ($selected + @('save', '--kind', 'knowledge', '--title', 'Receipt retries', '--text', 'Use PurchaseId for deduplication.'))
        $local = Invoke-SmokeJson $cli @('--root', $first, '--json', 'save', '--kind', 'rule', '--scope', 'private', '--title', 'My workflow', '--text', 'Test in Game A.')
        $team = Invoke-SmokeJson $rbx ($selected + @('save', '--kind', 'fix', '--title', 'Linked config', '--text', 'Checked in Game A.', '--path', 'renium.project.jsonc'))
        if ($shared.scope -ne 'global' -or $local.scope -ne 'private' -or $team.scope -ne 'project') {
            throw 'Unexpected scope for knowledge, private rule or linked fix.'
        }

        $fromCli = Invoke-SmokeJson $cli @('--root', $first, '--json', 'get', '--id', $team.id)
        $fromPlugin = Invoke-SmokeJson $rbx ($selected + @('get', '--id', $local.id))
        if ($fromCli.text -ne $team.text -or $fromPlugin.text -ne $local.text) {
            throw 'CLI and plugin did not resolve the same project.'
        }
        $files = @(Get-ChildItem -LiteralPath (Join-Path $first '.braindead/entries') -File -Filter '*.json')
        if ($files.Count -ne 1 -or $files[0].BaseName -ne $team.id) {
            throw 'Only the project entry should be stored in the game repository.'
        }
        $other = Invoke-SmokeJson $rbx @('braindead', 'list')
        if ($other.total -ne 1 -or $other.results[0].id -ne $shared.id -or $other.warnings.Count -ne 0) {
            throw 'Game B should see only the global entry from Game A.'
        }
        Write-Output 'Passed Renium plugin installation, project selection, storage isolation and CLI interoperability.'
    } finally {
        Pop-Location
    }
} finally {
    $env:RENIUM_PLUGIN_HOME = $oldPluginHome
    $env:BRAINDEAD_HOME = $oldMemoryHome
    $resolved = (Resolve-Path -LiteralPath $sandbox).ProviderPath
    if ($resolved -ne (Join-Path $temporary $name)) { throw "Unexpected temporary directory $resolved" }
    Remove-Item -LiteralPath $resolved -Recurse -Force
}
