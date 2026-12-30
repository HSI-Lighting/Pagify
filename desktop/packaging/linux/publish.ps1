# Publish the Linux build that `build.sh` made to GitHub (HSI-Lighting/release), signed with
# Pagify's update key, for new installs and for every installed Linux Pagify (`update.rs`).
#
#     powershell -ExecutionPolicy Bypass -File packaging\linux\publish.ps1 -From <folder with the .deb and .tar.gz> [-Test]
#
# Run on the PC that has the key and the HSI-Lighting account, after the Windows build of
# the same version is out. It never touches what Windows updates from: the release is one
# of its own (`pagify-linux-v<version>`) and so is the feed (`pagify/latest-linux.json`).
# `-Test` marks the release as a test version.
param(
    [Parameter(Mandatory = $true)][string]$From,
    [switch]$Test
)
$ErrorActionPreference = "Stop"

$Root = Resolve-Path "$PSScriptRoot\..\.."
$CargoToml = Get-Content (Join-Path $Root "Cargo.toml") -Raw
if ($CargoToml -notmatch '(?ms)^\[workspace\.package\].*?^version\s*=\s*"([^"]+)"') { throw "no [workspace.package] version in $Root\Cargo.toml" }
$Version = $Matches[1]
$Archive = "pagify_${Version}_linux.tar.gz"
$Deb = "pagify_${Version}_amd64.deb"
foreach ($File in $Archive, $Deb) {
    if (-not (Test-Path (Join-Path $From $File))) { throw "no $File in $From - run build.sh for $Version first" }
}

$Key = if ($env:PAGIFY_UPDATE_KEY) { $env:PAGIFY_UPDATE_KEY } else { "E:\KEYS\Pagify\pagify-updater.key" }
if (-not (Test-Path $Key)) { throw "no Pagify update key at $Key (PAGIFY_UPDATE_KEY names another place)" }
Push-Location $Root
$Signature = & cargo run -q --release --locked -p pagify_app --example sign_update -- $Key (Join-Path $From $Archive)
$Signed = $LASTEXITCODE -eq 0 -and $Signature
Pop-Location
if (-not $Signed) { throw "signing $Archive failed" }

# Only the HSI-Lighting account can write the release repo: its token, as git keeps it.
$env:GIT_TERMINAL_PROMPT = "0"; $env:GCM_INTERACTIVE = "never"
$Token = ("protocol=https`nhost=github.com`nusername=HSI-Lighting`n`n" | git credential fill | Where-Object { $_ -like "password=*" }) -replace '^password=', ''
if (-not $Token) { throw "git holds no GitHub credential for HSI-Lighting" }
[Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
$Api = "https://api.github.com/repos/HSI-Lighting/release"
$Headers = @{ Authorization = "Bearer $Token"; Accept = "application/vnd.github+json" }

$Tag = "pagify-linux-v$Version"
try { $Release = Invoke-RestMethod "$Api/releases/tags/$Tag" -Headers $Headers }
catch {
    $New = @{
        tag_name = $Tag; target_commitish = "main"; prerelease = [bool]$Test
        # Never the repo's "latest": that is not for this to change.
        make_latest = "false"
        name = "Pagify $Version for Linux" + $(if ($Test) { " (test version)" })
        body = "Pagify $Version for 64-bit Linux, Ubuntu 22.04 and later or a relative.`n`n" +
            "- ``$Deb`` installs it: ``sudo apt install ./$Deb```n" +
            "- ``$Archive`` runs from any folder: unpack it and start ``Pagify`` in it."
    }
    $Release = Invoke-RestMethod "$Api/releases" -Method Post -Headers $Headers -ContentType "application/json" -Body ($New | ConvertTo-Json)
}
foreach ($File in $Archive, $Deb) {
    # Publishing the same version again replaces its files.
    foreach ($Old in @($Release.assets | Where-Object { $_.name -eq $File })) {
        Invoke-RestMethod "$Api/releases/assets/$($Old.id)" -Method Delete -Headers $Headers | Out-Null
    }
    Invoke-RestMethod "https://uploads.github.com/repos/HSI-Lighting/release/releases/$($Release.id)/assets?name=$File" `
        -Method Post -Headers $Headers -ContentType "application/octet-stream" -InFile (Join-Path $From $File) | Out-Null
}

# Last, once what it names is there.
$Url = "https://github.com/HSI-Lighting/release/releases/download/$Tag/$Archive"
$Feed = [ordered]@{
    version   = $Version
    notes     = "Pagify $Version"
    pub_date  = (Get-Date).ToUniversalTime().ToString("yyyy-MM-ddTHH:mm:ssZ")
    platforms = [ordered]@{ "linux-x86_64" = [ordered]@{ signature = "$Signature"; url = $Url } }
} | ConvertTo-Json -Depth 4
$FeedApi = "$Api/contents/pagify/latest-linux.json"
$Put = @{ message = "Pagify $Version (linux)"; branch = "main"; content = [Convert]::ToBase64String([Text.Encoding]::UTF8.GetBytes($Feed)) }
try { $Put.sha = (Invoke-RestMethod "$FeedApi`?ref=main" -Headers $Headers).sha } catch { }
Invoke-RestMethod $FeedApi -Method Put -Headers $Headers -ContentType "application/json" -Body ($Put | ConvertTo-Json) | Out-Null
Write-Host "==> published $Version to GitHub: $Url (feed pagify/latest-linux.json)"
