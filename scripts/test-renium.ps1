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

# Runs a command that must fail and returns its exit code, stdout and stderr.
function Invoke-SmokeFailure([string] $Program, [string[]] $Arguments) {
    $ErrorActionPreference = 'Continue'
    $lines = @(& $Program @Arguments 2>&1)
    $code = $LASTEXITCODE
    if ($code -eq 0) { throw "$Program $Arguments unexpectedly succeeded. $($lines -join ' ')" }
    $stderr = @($lines | Where-Object { $_ -is [System.Management.Automation.ErrorRecord] } | ForEach-Object { "$_" })
    $stdout = @($lines | Where-Object { $_ -isnot [System.Management.Automation.ErrorRecord] } | ForEach-Object { "$_" })
    return [pscustomobject]@{ Code = $code; Stdout = ($stdout -join "`n"); Stderr = ($stderr -join "`n") }
}

# Run mutations once. Compare reads and rejected requests against
# the standalone CLI on the same isolated store, including the error message.
function Invoke-LibraryCommand {
    param([string[]] $Arguments, [hashtable] $Data, [string] $Game = $first,
          [switch] $Write, [switch] $Reject)
    if ($null -ne $Data) {
        $json = ConvertTo-Json -InputObject $Data -Compress -Depth 10
        # Legacy native passing strips quotes and splits quoted JSON values at
        # spaces. Compact JSON only has spaces inside strings (e.g. Game B).
        if ($PSVersionTable.PSVersion -lt [version]'7.3' -or $PSNativeCommandArgumentPassing -eq 'Legacy') {
            $json = $json.Replace(' ', '\u0020').Replace('"', '\"')
        }
        $Arguments += @('--data', $json)
    }
    $pluginArgs = @('--project', (Join-Path $Game 'renium.project.jsonc'), 'braindead') + $Arguments
    $cliArgs = @('--root', $Game, '--json') + $Arguments
    if ($Reject) {
        $pluginError = Invoke-SmokeFailure $rbx $pluginArgs
        $cliError = Invoke-SmokeFailure $cli $cliArgs
        $reason = ConvertFrom-Json -InputObject $cliError.Stderr
        $pluginMessage = $pluginError.Stderr
        if ($pluginMessage.TrimStart().StartsWith('{')) {
            $pluginMessage = (ConvertFrom-Json -InputObject $pluginMessage).error
        }
        if ($pluginError.Stdout -or $cliError.Stdout -or $reason.code -ne 'request_failed' -or
            -not $reason.message -or -not $pluginMessage.Contains($reason.message)) {
            throw "Different rejection for $Arguments. $($pluginError.Stderr) / $($cliError.Stderr)"
        }
        return
    }
    $result = Invoke-SmokeJson $rbx $pluginArgs
    $actual = ConvertTo-Json -InputObject $result -Depth 30 -Compress
    if ($actual -match '"(owner|grants|access)":') { throw 'Exposed library ACL.' }
    if (-not $Write) {
        $direct = Invoke-SmokeJson $cli $cliArgs
        if ($actual -cne (ConvertTo-Json -InputObject $direct -Depth 30 -Compress)) {
            throw "Renium and CLI disagree on $Arguments."
        }
    }
    return $result
}

function Test-ReniumOnboard {
    # A third project deliberately starts without Braindead initialization.
    $game = Join-Path $sandbox 'Harbor Discovery'
    $null = Invoke-SmokeCommand $rbx @('init', $game)
    $scripts = Join-Path $game 'Discovery'
    $null = New-Item -ItemType Directory -Path $scripts
    $source = Join-Path $scripts 'FreightLedger.luau'
    $relative = 'Discovery/FreightLedger.luau'
    [IO.File]::WriteAllText($source, "local M = {}`nfunction M.freightDue() return 7 end`nreturn M`n")
    $hash = (Get-FileHash -LiteralPath $source).Hash
    $state = Join-Path $game '.braindead'
    $page = Invoke-LibraryCommand @('onboard', '--action', 'preview', '--path', 'Discovery',
        '--limit', '1', '--offset', '0', '--budget', '600') -Game $game
    if ($page.items.Count -ne 1 -or $page.items[0].path -ne $relative -or $page.scope -ne 'private') {
        throw 'Renium onboard preview failed to isolate the requested script.'
    }
    Invoke-LibraryCommand @('onboard', '--action', 'preview', '--path', '../outside') -Game $game -Reject
    Invoke-LibraryCommand @('onboard', '--action', 'apply', '--budget', '127') -Game $game -Reject
    $hint = Invoke-LibraryCommand @('brief', '--query', 'FreightLedger', '--path', $relative) -Game $game
    if ($hint.onboard.items[0].path -ne $relative -or (Test-Path -LiteralPath $state)) {
        throw 'Expected a private pre-init hint without creating project storage.'
    }
    $null = Invoke-LibraryCommand @('init') -Game $game -Write
    foreach ($action in @('apply', 'refresh', 'status')) {
        $report = Invoke-LibraryCommand @('onboard', '--action', $action, '--path', 'Discovery',
            '--budget', '600') -Game $game -Write:($action -ne 'status')
        if ($report.action -ne $action -or $report.scope -ne 'private' -or $report.estimated_tokens -gt 600) {
            throw "Unexpected Renium onboard $action result."
        }
    }
    $after = Invoke-LibraryCommand @('brief', '--query', 'FreightLedger', '--detail', 'full', '--budget', '400') -Game $game
    $other = Invoke-LibraryCommand @('brief', '--query', 'FreightLedger', '--budget', '400') -Game $second
    if ((Get-FileHash -LiteralPath $source).Hash -ne $hash -or
        ($after | ConvertTo-Json -Depth 20 -Compress) -notmatch 'FreightLedger' -or
        ($other | ConvertTo-Json -Depth 20 -Compress) -match 'FreightLedger') {
        throw 'Project discovery changed source, lost the script or crossed project boundaries.'
    }
    Write-Output 'Passed private Roblox discovery, scoped maintenance and CLI parity through Renium.'
}

function Test-ReniumWorkflow {
    $game = Join-Path $sandbox 'Freight Workflow'
    $null = Invoke-SmokeCommand $rbx @('init', $game)
    $null = Invoke-LibraryCommand @('init') -Game $game -Write
    $file = 'Ledger.luau'
    $path = Join-Path $game $file
    [IO.File]::WriteAllText($path, "return { fee = 7 }`n")
    $options = @('--task', 'freight:42', '--path', $file, '--budget', '4000')
    $start = Invoke-LibraryCommand (@('begin', '--query', 'Ledger') + $options) -Game $game -Write
    if ($start.task -ne 'freight:42' -or $start.changes.total -ne 0 -or $null -eq $start.brief) {
        throw 'Renium did not start a focused task.'
    }
    Invoke-LibraryCommand @('begin', '--task', '../outside') -Game $game -Reject
    Invoke-LibraryCommand @('finish', '--budget', '127') -Game $game -Reject
    $data = @{ confirmed = $true; title = 'Freight fee'; text = 'Bill each shipment once.'; path = $file }
    $sync = Invoke-LibraryCommand (@('sync') + $options) -Data $data -Game $game -Write
    if ($sync.decision.scope -ne 'private' -or $sync.decision.status -ne 'created') {
        throw 'Renium failed to save a private decision.'
    }
    [IO.File]::WriteAllText($path, "return { fee = 8 }`n")
    $hash = (Get-FileHash -LiteralPath $path).Hash
    $stale = Invoke-LibraryCommand (@('sync') + $options) -Game $game -Write
    if ($stale.changes.total -ne 1 -or $stale.stale.items[0].id -ne $sync.decision.id) {
        throw 'Renium missed the changed source or stale decision.'
    }
    $report = 'test report.json'
    [IO.File]::WriteAllText((Join-Path $game $report), '{"ok":true,"until":{"ok":true},"stopped":true}')
    $review = @{ confirmed = $true; id = $sync.decision.id; revision = $sync.decision.revision; path = $file }
    $done = Invoke-LibraryCommand (@('finish', '--report', $report) + $options) -Data $review -Game $game -Write
    if ($done.complete -or $done.stale.total -ne 0 -or $done.reports.imported -ne 1 -or
        ($hash -ne (Get-FileHash -LiteralPath $path).Hash)) {
        throw 'Renium failed the evidence check or changed a source.'
    }
    # Repeat on both transports after the mutation. A supplied report alone
    # cannot prove test coverage for a changed file.
    $repeat = Invoke-LibraryCommand (@('finish', '--report', $report) + $options) -Game $game
    if ($repeat.reports.duplicates -ne 1 -or $repeat.complete) {
        throw 'CLI and Renium must share a private task and deduplicate its reports.'
    }
    [IO.File]::WriteAllText((Join-Path $game $report), '{"ok":false,"until":{"ok":false}}')
    $failure = Invoke-LibraryCommand (@('sync', '--report', $report) + $options) -Game $game -Write
    if ($failure.reports.explicit.status -ne 'failed' -or 'playtest_failed' -notin $failure.open) {
        throw 'Renium missed an explicit failure.'
    }
    $ack = @{ confirmed = $true; reviewed_failure = $failure.reports.explicit.id }
    $acknowledged = Invoke-LibraryCommand (@('finish') + $options) -Data $ack -Game $game -Write
    if ($acknowledged.complete -or 'playtest_failed' -in $acknowledged.open -or
        $acknowledged.tests.status -eq 'passed') {
        throw 'Reviewing a failure cannot stand in for source-bound tests.'
    }
    Write-Output 'Passed task continuity, report handling and private decision review through Renium.'
}

function Test-ReniumLibrary {
    # Two synthetic 4x4 RGB PNGs. No external files or image services.
    $blue = Join-Path $first 'blue tile.png'
    $red = Join-Path $first 'red.png'
    [IO.File]::WriteAllBytes($blue, [Convert]::FromBase64String('iVBORw0KGgoAAAANSUhEUgAAAAQAAAAECAIAAAAmkwkpAAAAEElEQVR4nGMQDC2HIwbiOABhAw3RJZdmCgAAAABJRU5ErkJggg=='))
    [IO.File]::WriteAllBytes($red, [Convert]::FromBase64String('iVBORw0KGgoAAAANSUhEUgAAAAQAAAAECAIAAAAmkwkpAAAAEElEQVR4nGMoNxaEIwbiOAA2gwuxUS1XXAAAAABJRU5ErkJggg=='))
    $blueHash = (Get-FileHash -LiteralPath $blue -Algorithm SHA256).Hash
    $redHash = (Get-FileHash -LiteralPath $red -Algorithm SHA256).Hash
    $import = @('asset', '--action', 'import', '--path', 'blue tile.png')
    $asset = Invoke-LibraryCommand ($import + @('--scope', 'project')) -Write -Data @{
        name = 'HarborTile'; tags = @('harbor'); description = 'Synthetic tile'
    }
    $id = $asset.id
    $get = @('asset', '--action', 'get', '--id', $id)
    $v1 = Invoke-LibraryCommand $get
    $similar = Invoke-LibraryCommand @('asset', '--action', 'similar', '--path', 'blue tile.png')
    if (-not $id -or $v1.name -ne 'HarborTile' -or $v1.version.sha256 -ne $blueHash -or
        $v1.scope -ne 'project' -or $similar.items[0].id -ne $id) { throw 'Wrong imported image or match.' }

    $v2 = Invoke-LibraryCommand @('asset', '--action', 'import', '--id', $id, '--path', 'red.png') -Write
    $history = Invoke-LibraryCommand @('asset', '--action', 'history', '--id', $id)
    $old = Invoke-LibraryCommand $get -Data @{version = 1}
    if ($v2.sha256 -ne $redHash -or $history.active -ne 2 -or $history.items.Count -ne 2 -or
        $old.version.sha256 -ne $blueHash) { throw 'Asset history lost an original.' }
    $activate = @('asset', '--action', 'activate', '--id', $id)
    Invoke-LibraryCommand $activate -Data @{version = 99} -Reject
    $null = Invoke-LibraryCommand $activate -Data @{version = 1} -Write
    $restore = @('asset', '--action', 'restore', '--id', $id, '--path')
    $null = Invoke-LibraryCommand ($restore + 'copy.png') -Write
    $null = Invoke-LibraryCommand @('asset', '--action', 'preview', '--id', $id, '--path', 'thumb.png') -Write
    Invoke-LibraryCommand ($restore + 'red.png') -Reject
    Invoke-LibraryCommand ($restore + '../escape.png') -Reject
    $thumb = [IO.File]::ReadAllBytes((Join-Path $first 'thumb.png'))
    if ((Get-FileHash -LiteralPath (Join-Path $first 'copy.png')).Hash -ne $blueHash -or
        (Get-FileHash -LiteralPath $red).Hash -ne $redHash -or (Test-Path -LiteralPath (Join-Path $sandbox 'escape.png')) -or
        [BitConverter]::ToString($thumb, 0, 8) -ne '89-50-4E-47-0D-0A-1A-0A') { throw 'Unsafe or incorrect image output.' }

    $save = @('style', '--action', 'save', '--area', 'shop', '--component', 'buttons')
    $rules = @{colors = @{accent = '#115577'}; layout = @{gap = 8}}
    $design = @{name = 'HarborButtons'; rules = $rules; assets = @($id); active = $true}
    $style = Invoke-LibraryCommand ($save + @('--scope', 'project')) -Data $design -Write
    $panel = Invoke-LibraryCommand @('style', '--action', 'save', '--component', 'panels') -Write -Data @{
        name = 'Slate'; rules = @{layout = @{gap = 4}}
    }
    $resolved = Invoke-LibraryCommand @('style', '--action', 'resolve', '--area', 'shop', '--component', 'buttons')
    $mix = Invoke-LibraryCommand @('style', '--action', 'compose', '--area', 'menu') -Write -Data @{
        components = @{buttons = $style.id; panels = $panel.id}
    }
    $viaMix = Invoke-LibraryCommand @('style', '--action', 'resolve', '--style', $mix.id, '--component', 'panels')
    $brief = Invoke-LibraryCommand @('brief', '--style', $style.id, '--query', 'colors', '--budget', '1200')
    if ($resolved.id -ne $style.id -or $resolved.rules.colors.accent -ne '#115577' -or
        $resolved.assets -notcontains $id -or $viaMix.id -ne $panel.id -or $viaMix.via -ne $mix.id -or
        $brief.design.id -ne $style.id -or $brief.estimated_tokens -gt 1200) { throw 'Style selection or composition failed.' }

    Invoke-LibraryCommand ($import + @('--scope', 'global')) -Reject
    Invoke-LibraryCommand ($save + @('--scope', 'global')) -Data $design -Reject
    Invoke-LibraryCommand ($import + @('--data', '[]')) -Reject
    Invoke-LibraryCommand $save -Data @{name = 'Bad'; rules = $rules; unknown = 1} -Reject
    # Reverse the direction too. Both private defaults must be readable by the owner.
    $private = Invoke-SmokeJson $cli @('--root', $first, '--json', 'asset', '--action', 'import', '--path', 'red.png')
    $privateImage = Invoke-LibraryCommand @('asset', '--action', 'get', '--id', $private.id)
    $privatePanel = Invoke-LibraryCommand @('style', '--action', 'get', '--id', $panel.id)
    if ($privateImage.scope -ne 'private' -or $privatePanel.scope -ne 'private' -or
        $privateImage.version.sha256 -ne $redHash) { throw 'Expected intact private defaults.' }

    foreach ($record in @(
        @{cmd = 'asset'; id = $id; hidden = $private.id; name = 'HarborTile'},
        @{cmd = 'style'; id = $style.id; hidden = $panel.id; name = 'HarborButtons'}
    )) {
        $cmd = $record.cmd
        $read = @($cmd, '--action', 'get', '--id', $record.id)
        $grant = @($cmd, '--action', 'grant', '--id', $record.id)
        # The private composition can also contain the name of its linked style.
        $search = @($cmd, '--action', 'search', '--query', $record.name, '--scope', 'project', '--limit', '1', '--offset', '0')
        $hits = Invoke-LibraryCommand $search
        $known = Invoke-LibraryCommand ($search + @('--known', $record.id))
        $hidden = Invoke-LibraryCommand $search -Game $second
        if ($hits.items[0].id -ne $record.id -or $hits.partial -or $known.items.Count -or $hidden.items.Count) {
            throw "Unexpected $cmd search or visibility."
        }
        Invoke-LibraryCommand $read -Game $second -Reject
        Invoke-LibraryCommand ($grant + @('--scope', 'global')) -Reject
        Invoke-LibraryCommand @($cmd, '--action', 'grant', '--id', $record.hidden) -Data @{global = $true} -Reject
        $null = Invoke-LibraryCommand $grant -Data @{project = $second} -Write
        $visible = Invoke-LibraryCommand $read -Game $second
        if ($visible.id -ne $record.id -or $visible.scope -ne 'project') { throw "Wrong $cmd grant." }
        Invoke-LibraryCommand $grant -Game $second -Data @{global = $true} -Reject
        Invoke-LibraryCommand @($cmd, '--action', 'get', '--id', $record.hidden) -Game $second -Reject
        $null = Invoke-LibraryCommand $grant -Data @{global = $true} -Write
        $globalView = Invoke-LibraryCommand $read -Game $second
        if ($globalView.scope -ne 'global') { throw "Explicit global $cmd grant failed." }
    }
    Write-Output 'Passed Renium asset and style commands, CLI parity, versioning, composition and access checks.'

    $vault = Join-Path $sandbox 'Offline Vault'
    $folder = Join-Path $vault 'approved'
    $null = New-Item -ItemType Directory -Path $folder
    [IO.File]::WriteAllText((Join-Path $folder 'Slots.md'), "# VaultSlots`nUse eight slots.`n![[tile.png]]")
    [IO.File]::WriteAllText((Join-Path $vault 'Excluded.md'), "Do not import this note.")
    Copy-Item -LiteralPath $blue -Destination (Join-Path $folder 'tile.png')
    $options = @{folder = 'approved'}
    $preview = Invoke-LibraryCommand @('obsidian', '--path', $vault, '--action', 'preview') -Data $options
    if ($preview.scope -ne 'private' -or $preview.summary.notes -ne 1 -or $preview.summary.attachments -ne 1) {
        throw 'Vault selection or default scope failed.'
    }
    $apply = @('obsidian', '--path', $vault, '--action', 'import')
    $imported = Invoke-LibraryCommand $apply -Data $options -Write
    $again = Invoke-LibraryCommand $apply -Data $options -Write
    $moves = @($imported.items | Where-Object { $_.kind -eq 'note' })
    if ($imported.summary.conflicts -or $again.summary.created -or $again.summary.updated -or
        $again.summary.unchanged -ne 2 -or $moves.Count -ne 1) {
        throw 'Unexpected changes after importing or repeating a vault import.'
    }
    $note = Invoke-LibraryCommand @('get', '--id', $moves[0].id)
    if ($note.scope -ne 'private' -or $note.text -notmatch 'eight slots') { throw 'Wrong imported note.' }
    $searchArgs = @('search', '--query', 'VaultSlots', '--detail', 'ids', '--offset', '0', '--budget', '250')
    $ids = Invoke-LibraryCommand $searchArgs
    $skip = Invoke-LibraryCommand ($searchArgs + @('--known', $moves[0].id))
    if ($ids.results[0].id -ne $moves[0].id -or $skip.results.Count) { throw 'Search did not honor known IDs.' }
    foreach ($tool in @('graph', 'impact', 'code')) {
        $page = Invoke-LibraryCommand @($tool, '--path', 'Prices.luau', '--budget', '150')
        if ($page.estimated_tokens -gt 150 -or $page.budget -ne 150) { throw "Wrong $tool budget." }
    }
    $empty = Invoke-LibraryCommand @('search', '--query', 'VaultSlots') -Game $second
    if ($empty.total) { throw 'Private vault material crossed projects.' }
    Write-Output 'Passed Renium and CLI vault preview, scoped import, idempotency and privacy checks.'
}

$oldPluginHome = $env:RENIUM_PLUGIN_HOME
$oldMemoryHome = $env:BRAINDEAD_HOME
$oldPlace = $env:RENIUM_PLACE
$temporary = [System.IO.Path]::GetFullPath([System.IO.Path]::GetTempPath())
$name = 'braindead-smoke-' + [guid]::NewGuid().ToString('N')
$sandbox = (New-Item -ItemType Directory -Path (Join-Path $temporary $name)).FullName
try {
    $env:RENIUM_PLUGIN_HOME = Join-Path $sandbox 'plugins'
    $env:BRAINDEAD_HOME = Join-Path $sandbox 'memory'
    $env:RENIUM_PLACE = $null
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

        $vote = Invoke-SmokeJson $rbx ($selected + @('feedback', '--id', $team.id, '--vote', 'helpful'))
        $rated = Invoke-SmokeJson $cli @('--root', $first, '--json', 'get', '--id', $team.id)
        if ($vote.helpful -ne 1 -or $rated.helpful -ne 1 -or $rated.unhelpful -ne 0) {
            throw 'Feedback from the plugin did not persist in Game A.'
        }

        # Feed a synthetic Renium report directly to the CLI. No Studio session is needed.
        $report = '{"ok":false,"consoleErrors":{"server":{"entries":[{"message":"DataStore request throttled for SmokeProfile975331","playerId":817263548}]}}}'
        $output = $report | & $cli --root $first --json learn
        if ($LASTEXITCODE -ne 0) { throw 'Failed to import the synthetic playtest report.' }
        $learned = ConvertFrom-Json -InputObject ($output -join "`n")
        if ($learned.outcome -ne 'failed' -or $learned.lessons.Count -ne 1) {
            throw 'Expected a failed playtest and one inferred lesson.'
        }
        $summary = Invoke-SmokeJson $rbx ($selected + @('get', '--id', $learned.summary.id))
        if ($summary.scope -ne 'private' -or $summary.kind -ne 'playtest') {
            throw 'The playtest summary should stay private to Game A.'
        }
        $linkArgs = @('--id', $local.id, '--other', $summary.id)
        $linked = Invoke-SmokeJson $rbx ($selected + 'link' + $linkArgs)
        $review = Invoke-SmokeJson $rbx ($selected + @('review', '--scope', 'private'))
        if ($linked.links.Count -ne 1 -or $linked.links[0] -ne $summary.id -or
            $review.summary.entries -ne 2 -or $review.summary.dangling -ne 0) {
            throw 'Expected a valid link between the two private memories in Game A.'
        }
        $unlinked = Invoke-SmokeJson $rbx ($selected + 'unlink' + $linkArgs)
        $after = Invoke-SmokeJson $cli @('--root', $first, '--json', 'get', '--id', $local.id)
        if ($unlinked.links.Count -ne 0 -or $after.links.Count -ne 0) {
            throw 'Unlink did not remove the reference in Game A.'
        }

        $hits = Invoke-SmokeJson $rbx @('braindead', 'search', '--query', 'DataStore')
        if ($hits.total -ne 1 -or $hits.results[0].id -ne $learned.lessons[0].id -or
            $hits.results[0].scope -ne 'global' -or $hits.results[0].kind -ne 'knowledge' -or
            $hits.results[0].tags -notcontains 'inferred' -or $hits.results[0].text -notmatch 'Unverified') {
            throw 'Game B should find only the inferred DataStore advice and no private playtest summary.'
        }
        $stores = @($env:BRAINDEAD_HOME, (Join-Path $first '.braindead'), (Join-Path $second '.braindead'))
        foreach ($file in Get-ChildItem -LiteralPath $stores -File -Recurse -Filter '*.json') {
            if ([System.IO.File]::ReadAllText($file.FullName) -match 'SmokeProfile975331|817263548') {
                throw 'A raw identifier from the playtest report was persisted.'
            }
        }
        Write-Output 'Passed feedback, links, private review and cross-game playtest learning without raw identifiers.'

        [IO.File]::WriteAllText((Join-Path $first 'Prices.luau'), "local Prices = {}`nfunction Prices.quote() return 10 end`nreturn Prices")
        [IO.File]::WriteAllText((Join-Path $first 'Store.server.luau'), 'local Prices = require(script.Parent.Prices)')
        $inventory = Invoke-SmokeJson $rbx ($selected + @('index', '--rebuild'))
        $code = Invoke-SmokeJson $rbx ($selected + @('code', '--query', 'Prices.quote'))
        $graph = Invoke-SmokeJson $rbx ($selected + @('graph', '--path', 'Prices.luau'))
        $evidence = Invoke-SmokeJson $rbx ($selected + @('source', '--path', 'Prices.luau', '--line', '2', '--limit', '1'))
        if ($inventory.stats.parsed -lt 2 -or $code.files[0].path -ne 'Prices.luau' -or
            $graph.edges[0].to -ne 'Prices.luau' -or $evidence.text -ne 'function Prices.quote() return 10 end') {
            throw 'Luau inspection from the selected project failed.'
        }
        Write-Output 'Passed incremental Luau index, code, graph and bounded source inspection.'
        $impact = Invoke-SmokeJson $rbx ($selected + @('impact', '--path', 'Prices.luau', '--depth', '1'))
        $audit = Invoke-SmokeJson $rbx ($selected + @('audit', '--limit', '2'))
        $brief = Invoke-SmokeJson $rbx ($selected + @('brief', '--query', 'Prices.quote', '--budget', '600'))
        if ($impact.total -ne 1 -or $null -eq $audit.total -or $brief.estimated_tokens -gt 600 -or
            ($brief | ConvertTo-Json -Depth 10) -notmatch 'Prices.luau') {
            throw 'Project intelligence did not match the selected game or budget.'
        }
        $trace = '{"format":"braindead.trace","v":1,"side":"server","events":[[1,10,"m","Checkout","begin"]]}'
        $trace | & $cli --root $first --json trace | Out-Null
        if ($LASTEXITCODE -ne 0) { throw 'Trace import failed.' }
        $events = Invoke-SmokeJson $rbx ($selected + @('timeline', '--query', 'Checkout', '--limit', '1'))
        if ($events.total -ne 1 -or $events.events[0].graph.status -ne 'runtime_only') { throw 'Trace retrieval failed.' }
        $config = '{"schema":1,"tests":[{"id":"shop","paths":["Prices.luau"],"memories":[],"check":"ShopDone","timeout":30}]}'
        [IO.File]::WriteAllText((Join-Path $first '.braindead/tests.json'),$config)
        $plan = Invoke-SmokeJson $rbx ($selected + @('plan'))
        $records = Invoke-SmokeJson $rbx ($selected + @('results'))
        if ($plan.selected[0].id -ne 'shop' -or $records.total -ne 0) { throw 'Regression preview failed.' }
        Write-Output 'Passed read-only regression preview and evidence lookup.'
        $arch = Invoke-SmokeJson $rbx ($selected + @('architecture', '--path', 'Prices.luau', '--limit', '3'))
        $info = Invoke-SmokeJson $rbx ($selected + @('inspect', '--id', $local.id))
        $page = Invoke-SmokeJson $rbx ($selected + @('list', '--scope', $after.scope, '--kind', $after.kind, '--limit', '1', '--offset', '0'))
        if ($arch.scope -ne 'project' -or $arch.nodes.Count -lt 1 -or $info.focus.revision -ne $after.updated -or $page.total -lt 1) {
            throw 'Agent projections did not match the game or memory revision.'
        }
        $edited = Invoke-SmokeJson $rbx ($selected + @('update', '--id', $local.id, '--revision', $info.focus.revision, '--title', 'Reviewed by the agent'))
        if ($edited.title -ne 'Reviewed by the agent') { throw 'Conditional update through Renium failed.' }
        Write-Output 'Passed scoped architecture, inspection, listing and conditional editing.'

        # The revision read before the edit is now stale. Both entry points must refuse it.
        $stale = $info.focus.revision
        if ($edited.updated -eq $stale) { throw 'The edit did not advance the revision.' }
        $staleArgs = @('update', '--id', $local.id, '--revision', $stale, '--title', 'Stale overwrite')
        $viaPlugin = Invoke-SmokeFailure $rbx ($selected + $staleArgs)
        if ($viaPlugin.Stdout -ne '' -or $viaPlugin.Stderr -notmatch 'changed during this edit') {
            throw "Renium accepted or misreported a stale revision. $($viaPlugin.Stderr)"
        }
        $viaCli = Invoke-SmokeFailure $cli (@('--root', $first, '--json') + $staleArgs)
        $conflict = ConvertFrom-Json -InputObject $viaCli.Stderr
        if ($viaCli.Stdout -ne '' -or $conflict.code -ne 'revision_conflict') {
            throw "The CLI did not report revision_conflict. $($viaCli.Stderr)"
        }
        $kept = Invoke-SmokeJson $cli @('--root', $first, '--json', 'get', '--id', $local.id)
        $keptInfo = Invoke-SmokeJson $rbx ($selected + @('inspect', '--id', $local.id))
        if ($kept.title -ne 'Reviewed by the agent' -or $kept.text -ne $local.text -or
            $kept.updated -ne $edited.updated -or $keptInfo.focus.revision -ne $edited.updated) {
            throw 'A rejected stale update changed the stored memory.'
        }
        $missing = Invoke-SmokeFailure $cli @('--root', $first, '--json', 'update', '--id', 'l-0000000000000000', '--revision', $stale, '--title', 'Nobody')
        if ((ConvertFrom-Json -InputObject $missing.Stderr).code -ne 'not_found') {
            throw "A conditional update of an absent memory was not reported as not_found. $($missing.Stderr)"
        }
        # A writer holding the current revision still succeeds, and Renium sees the result.
        $fresh = Invoke-SmokeJson $cli @('--root', $first, '--json', 'update', '--id', $local.id, '--revision', $kept.updated, '--title', 'Reloaded edit')
        $seen = Invoke-SmokeJson $rbx ($selected + @('get', '--id', $local.id))
        if ($fresh.title -ne 'Reloaded edit' -or $seen.title -ne 'Reloaded edit' -or $seen.updated -ne $fresh.updated) {
            throw 'A reloaded update did not persist across CLI and Renium.'
        }
        Write-Output 'Passed stale revision rejection through Renium and CLI without data change.'

        # Two tests make plan paging observable. --limit 1 and --offset must split them.
        [IO.File]::WriteAllText((Join-Path $first 'Tax.luau'), "local Tax = {}`nreturn Tax")
        $null = Invoke-SmokeJson $rbx ($selected + @('index'))
        $config = '{"schema":1,"tests":[{"id":"shop","paths":["Prices.luau"],"memories":[],"check":"ShopDone","timeout":30},{"id":"tax","paths":["Tax.luau"],"memories":[],"check":"TaxDone","timeout":30}]}'
        [IO.File]::WriteAllText((Join-Path $first '.braindead/tests.json'), $config)
        $full = Invoke-SmokeJson $rbx ($selected + @('plan'))
        $head = Invoke-SmokeJson $rbx ($selected + @('plan', '--limit', '1'))
        $tail = Invoke-SmokeJson $rbx ($selected + @('plan', '--limit', '1', '--offset', '1'))
        $past = Invoke-SmokeJson $rbx ($selected + @('plan', '--limit', '1', '--offset', '2'))
        $ids = @($full.selected | ForEach-Object { $_.id })
        if ($ids.Count -ne 2 -or $full.selected_total -ne 2 -or $null -ne $full.next_offset -or $full.truncated) {
            throw 'The unpaged plan should list both tests.'
        }
        if (@($head.selected).Count -ne 1 -or $head.selected[0].id -ne $ids[0] -or $head.selected_total -ne 2 -or
            $head.limit -ne 1 -or $head.offset -ne 0 -or $head.next_offset -ne 1 -or -not $head.truncated) {
            throw 'plan --limit 1 did not return the first page.'
        }
        if (@($tail.selected).Count -ne 1 -or $tail.selected[0].id -ne $ids[1] -or $tail.selected_total -ne 2 -or
            $tail.offset -ne 1 -or $null -ne $tail.next_offset) {
            throw 'plan --offset 1 did not return the last page.'
        }
        if (@($past.selected).Count -ne 0 -or $past.selected_total -ne 2 -or $null -ne $past.next_offset) {
            throw 'An offset past the end should return an empty page with the full total.'
        }
        if ($head.digest -ne $full.digest -or $tail.digest -ne $full.digest -or $past.digest -ne $full.digest) {
            throw 'Paging changed the plan digest.'
        }
        # Second opinion from the CLI on the same data.
        $cliTail = Invoke-SmokeJson $cli @('--root', $first, '--json', 'plan', '--limit', '1', '--offset', '1')
        if ($cliTail.digest -ne $full.digest -or $cliTail.selected[0].id -ne $ids[1] -or $cliTail.selected_total -ne 2) {
            throw 'CLI and Renium disagree on the second plan page.'
        }
        foreach ($bad in @('0', '51')) {
            $rejected = Invoke-SmokeFailure $rbx ($selected + @('plan', '--limit', $bad))
            if ($rejected.Stderr -notmatch 'limit 1\.\.50') { throw "Renium accepted plan --limit $bad. $($rejected.Stderr)" }
            $rejected = Invoke-SmokeFailure $cli @('--root', $first, '--json', 'plan', '--limit', $bad)
            if ((ConvertFrom-Json -InputObject $rejected.Stderr).code -ne 'request_failed') {
                throw "The CLI accepted plan --limit $bad. $($rejected.Stderr)"
            }
        }
        $records = Invoke-SmokeJson $cli @('--root', $first, '--json', 'results')
        if ($records.total -ne 0) { throw 'Plan previews must not record regression evidence.' }
        Write-Output 'Passed plan paging with --limit and --offset, bound checks and CLI cross-check.'
        Write-Output 'Passed private offline trace import and timeline.'
        Write-Output 'Passed change impact, audit and budgeted context through Renium.'

        # Older releases lack both commands. A broken 0.9 manifest must fail.
        $manifest = Get-Content -Raw -LiteralPath (Join-Path $package 'renium-plugin.json') | ConvertFrom-Json
        if ((Invoke-SmokeCommand $cli @('--version')) -ne "braindead $($manifest.version)") {
            throw 'Package manifest and CLI versions differ.'
        }
        if ([version]($manifest.version -split '-')[0] -ge [version]'0.9.0') {
            Test-ReniumLibrary
        }
        if ([version]($manifest.version -split '-')[0] -ge [version]'1.0.0') {
            Test-ReniumOnboard
        }
        if ([version]($manifest.version -split '-')[0] -ge [version]'1.1.0') {
            Test-ReniumWorkflow
        }
    } finally {
        Pop-Location
    }
} finally {
    $env:RENIUM_PLUGIN_HOME = $oldPluginHome
    $env:BRAINDEAD_HOME = $oldMemoryHome
    $env:RENIUM_PLACE = $oldPlace
    $resolved = (Resolve-Path -LiteralPath $sandbox).ProviderPath
    if ($resolved -ne (Join-Path $temporary $name)) { throw "Unexpected temporary directory $resolved" }
    Remove-Item -LiteralPath $resolved -Recurse -Force
}
