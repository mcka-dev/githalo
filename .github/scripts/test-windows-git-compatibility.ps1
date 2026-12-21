[CmdletBinding()]
param(
    [Parameter(Mandatory)]
    [string] $WorkDirectory,
    [string] $ArchivePath
)

$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true

$releaseTag = 'v2.43.0.windows.1'
$expectedVersion = 'git version 2.43.0.windows.1'
$assetName = 'PortableGit-2.43.0-64-bit.7z.exe'
$assetHash = 'c76216d032685fa972d129eca30f8c9fb957eb9f46ccbce954e70e07d6211961'
$releaseUrl = "https://github.com/git-for-windows/git/releases/download/$releaseTag/$assetName"

$testDirectory = (New-Item -ItemType Directory -Force -Path $WorkDirectory).FullName
$runDirectory = (New-Item -ItemType Directory -Path (Join-Path $testDirectory "git-compatibility-$([guid]::NewGuid().ToString('N'))")).FullName
if (-not $ArchivePath) {
    $ArchivePath = Join-Path $runDirectory $assetName
    Invoke-WebRequest -Uri $releaseUrl -OutFile $ArchivePath -MaximumRetryCount 2
}
$archive = (Get-Item -LiteralPath $ArchivePath).FullName
$actualHash = (Get-FileHash -LiteralPath $archive -Algorithm SHA256).Hash
if ($actualHash -ne $assetHash) {
    throw "SHA-256 mismatch for $assetName. Expected $assetHash, got $actualHash."
}

$sevenZip = Join-Path $env:ProgramFiles '7-Zip\7z.exe'
if (-not (Test-Path -LiteralPath $sevenZip -PathType Leaf)) {
    $sevenZip = (Get-Command 7z.exe -CommandType Application).Source
}
$gitRoot = Join-Path $runDirectory 'git'
& $sevenZip x $archive "-o$gitRoot" -y -bso0 -bsp0
$gitBin = Join-Path $gitRoot 'cmd'
$gitExe = Join-Path $gitBin 'git.exe'

$tests = @(
    'remote_and_upstream_ops::submodule_no_preserves_parent_porcelain_without_fetching_children'
    'remote_and_upstream_ops::submodule_yes_fetches_both_populated_children_without_checkout'
    'remote_and_upstream_ops::submodule_on_demand_fetches_only_the_required_child'
    'remote_and_upstream_ops::submodule_on_demand_finds_gitlinks_in_intermediate_commits'
    'remote_and_upstream_ops::submodule_fetch_failure_keeps_parent_counts_and_retries_current_tip'
    'remote_and_upstream_ops::submodule_fetch_failure_stops_pull_before_integrating'
    'staging_ops::selected_staged_hunk_keeps_other_staged_and_unstaged_edits_in_same_file'
    'staging_ops::selected_unstaged_hunks_compose_with_disjoint_staged_changes_and_reject_overlap'
    'staging_ops::embedded_worktree_diff_identifies_the_gitlink_instead_of_its_metadata'
    'staging_ops::batch_stage_keeps_a_nested_gitlink_distinct_from_its_siblings'
    'repo_admin_ops::worktree_move_preserves_index_working_files_and_git_identity'
    'repo_admin_ops::worktree_move_rejects_an_occupied_destination_without_changing_either_side'
    'repo_admin_ops::worktree_move_refuses_locked_worktree_until_unlocked'
    'worktree_workspace::worktree_move_keeps_registration_and_rebinds_the_active_path'
    'repo_admin_ops::worktree_repair_reconnects_locked_linked_worktree_after_move'
    'repo_admin_ops::worktree_repair_reconnects_linked_worktree_after_main_moves'
    'repo_admin_ops::worktree_repair_leaves_unrelated_and_mismatched_paths_untouched'
    'worktree_workspace::worktree_repair_rebinds_registered_and_active_worktree'
)

$savedPath = $env:Path
$savedExecPath = $env:GIT_EXEC_PATH
$savedConfigGlobal = $env:GIT_CONFIG_GLOBAL
$savedConfigNoSystem = $env:GIT_CONFIG_NOSYSTEM
try {
    $env:Path = "$gitBin;$savedPath"
    $env:GIT_EXEC_PATH = $null
    $env:GIT_CONFIG_GLOBAL = 'NUL'
    $env:GIT_CONFIG_NOSYSTEM = '1'
    $resolvedGit = (Get-Command git.exe -CommandType Application | Select-Object -First 1).Source
    $reportedVersion = & git.exe --version
    if ($resolvedGit -ne $gitExe -or $reportedVersion -ne $expectedVersion) {
        throw "Expected $expectedVersion at $gitExe. Found $reportedVersion at $resolvedGit."
    }
    Write-Host "Testing $reportedVersion at $resolvedGit"

    $manifest = Join-Path $PSScriptRoot '../../client/Cargo.toml'
    $listed = cargo test --manifest-path $manifest --locked --no-default-features --test integration -- --list --exact @tests
    $listedNames = @($listed | ForEach-Object {
        if ($_ -match '^(.+): test$') { $Matches[1] }
    })
    if ($listedNames.Count -ne $tests.Count) {
        throw "Expected $($tests.Count) compatibility tests. Found $($listedNames.Count)."
    }
    $difference = Compare-Object -ReferenceObject $tests -DifferenceObject $listedNames
    if ($difference) {
        throw "Unexpected compatibility test selection. $($difference | Out-String)"
    }
    cargo test --manifest-path $manifest --locked --no-default-features --test integration -- --exact --test-threads=4 @tests
}
finally {
    $env:Path = $savedPath
    $env:GIT_EXEC_PATH = $savedExecPath
    $env:GIT_CONFIG_GLOBAL = $savedConfigGlobal
    $env:GIT_CONFIG_NOSYSTEM = $savedConfigNoSystem
}
