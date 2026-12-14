$ErrorActionPreference = 'Stop'
$tags = @(git tag --points-at HEAD)
if ($LASTEXITCODE -ne 0) { throw 'Cannot query commit tags' }
$version = $tags | Sort-Object | Select-Object -First 1
if (!$version) { $version = git rev-parse --short=12 HEAD }
if ($LASTEXITCODE -ne 0 -or !$version) { throw 'Cannot determine commit version' }
$safeVersion = $version -replace '[^a-zA-Z0-9._-]', '_'
"version=$version" >> $env:GITHUB_OUTPUT
"artifact_version=$safeVersion" >> $env:GITHUB_OUTPUT
"HAMSTER_VERSION=$version" >> $env:GITHUB_ENV
# Increases for new workflow runs, unchanged on reruns.
"HAMSTER_VERSION_CODE=$env:GITHUB_RUN_NUMBER" >> $env:GITHUB_ENV

# Only edit the disposable Actions checkout; keep local project versions unchanged.
# Cargo package versions must be SemVer, so set clap's displayed version directly.
$literal = ConvertTo-Json -InputObject ([string]$version) -Compress
$mainPath = 'crates/hamster-wheel/src/main.rs'
$main = [IO.File]::ReadAllText((Join-Path $PWD $mainPath))
$versionPattern = '(#\[command\(\s*)version(?=\s*,)'
if ([regex]::Matches($main, $versionPattern).Count -ne 1) { throw 'wheel version declaration changed' }
$main = [regex]::Replace($main, $versionPattern, [System.Text.RegularExpressions.MatchEvaluator]{ param($match) $match.Groups[1].Value + "version = $literal" })
[IO.File]::WriteAllText((Join-Path $PWD $mainPath), $main)
$gradlePath = Join-Path $PWD 'android/app/build.gradle.kts'
$gradle = [IO.File]::ReadAllText($gradlePath)
if ($gradle -notmatch 'versionName = "[^"]*"' -or $gradle -notmatch 'versionCode = \d+') {
    throw 'Android version declarations changed'
}
$kotlinLiteral = $literal.Replace('$', '\$')
$gradle = [regex]::Replace($gradle, 'versionName = "[^"]*"', [System.Text.RegularExpressions.MatchEvaluator]{ param($match) "versionName = $kotlinLiteral" })
$gradle = [regex]::Replace($gradle, 'versionCode = \d+', "versionCode = $env:GITHUB_RUN_NUMBER")
[IO.File]::WriteAllText($gradlePath, $gradle)
