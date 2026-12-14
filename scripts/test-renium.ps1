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
