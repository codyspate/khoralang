# Installs the Khora toolchain on Windows.
#
#     irm https://raw.githubusercontent.com/codyspate/khoralang/main/install.ps1 | iex
#
# For a release candidate, `installrc.ps1` is this with `-Pre`:
#
#     irm https://raw.githubusercontent.com/codyspate/khoralang/main/installrc.ps1 | iex
#
# It exists because `iex` cannot pass an argument to what it is piped, and the
# alternative -- save to disk, run with a flag -- is three lines in the place
# where somebody is deciding whether this is worth ten minutes.
#
# The counterpart to `install.sh`, which cannot run here: `curl | sh` needs a
# shell Windows does not have, and telling people to install one first is a
# worse first five minutes than a second script.
#
# Downloads the release for this machine, checks it against the published
# checksum, and unpacks it into %USERPROFILE%\.khora. Nothing is compiled and
# nothing needs administrator. `Remove-Item -Recurse ~\.khora` and taking the
# directory out of your PATH, both printed at the end, undo it.
#
# Run this once. After it, `khora` manages itself: `khora toolchain update` gets
# the next release, `khora toolchain install` gets a particular one, and
# `khora toolchain default` chooses between them.
#
# Running it again replaces the `khora` on the PATH, which nothing else does,
# and only what a release holds: every installed toolchain, the package store
# and the cache stay, the version it replaces is kept as a toolchain, and the
# default is cleared so that `khora --version` is what was just installed.
[CmdletBinding()]
param(
    [string] $Version = "",
    [switch] $Pre,
    [string] $To = "",
    [switch] $NoModifyPath
)

$ErrorActionPreference = "Stop"
$Repo = "codyspate/khoralang"
$Home_ = if ($To) { $To } elseif ($env:KHORA_HOME) { $env:KHORA_HOME }
         else { Join-Path $env:USERPROFILE ".khora" }

function Fail($message) {
    Write-Host ""
    Write-Host "install: $message" -ForegroundColor Red
    Write-Host ""
    exit 1
}

$arch = switch ($env:PROCESSOR_ARCHITECTURE) {
    "AMD64" { "x86_64" }
    "ARM64" { "aarch64" }
    default { Fail "unsupported processor: $env:PROCESSOR_ARCHITECTURE" }
}
$triple = "$arch-pc-windows-msvc"

# Two channels, and GitHub already had them: a candidate is published as a
# *pre-release*. So a plain run never reaches one and `-Pre` is how somebody
# volunteers to test. `-Pre` means "include candidates" rather than "only
# candidates" — the narrower reading would install the candidate that preceded
# a stable release the day after it shipped.
#
# **A failed request is an answer, not a failure**, and an empty list is the
# answer whenever every release so far is a candidate. `Invoke-RestMethod`
# throws on a 404, and `$ErrorActionPreference = "Stop"` turns that into a page
# of PowerShell exception text ending in `WebCmdletWebResponseException` --
# which sends the reader to look at their network for something that is
# working exactly as designed. So it is caught, and what is said instead names
# the candidate that does exist and the command that installs it.
function Ask($url) {
    try {
        Invoke-RestMethod -Uri $url -Headers @{ "User-Agent" = "khora-install" }
    } catch {
        $null
    }
}

# **`/releases/latest` is not asked any more, and the reason is a bug this
# had.** It means "the newest release in this repository that is not a draft or
# a pre-release" -- the whole repository. The VS Code extension is released
# from here too, on `vscode-v*` tags, and it is not a pre-release, because
# there is nothing provisional about it. So `/releases/latest` began returning
# the editor extension, `TrimStart("v")` turned `vscode-v0.3.0` into
# `scode-v0.3.0`, and a plain run went looking for
# `khora-scode-v0.3.0-<triple>.zip`. `-Pre` broke the same way, because
# `/releases` is newest first and the extension was newest.
#
# A tag names a toolchain when it is `v` and then a digit. `vscode-v0.3.0` also
# starts with `v`; the digit is what tells them apart.
#
# `per_page=100`, GitHub's maximum: the default page is 30, and 30 releases
# created after the highest one -- candidates, backports, editor extension
# releases -- would push it off the only page read.
function Toolchains($repo) {
    $all = Ask "https://api.github.com/repos/$repo/releases?per_page=100"
    if (-not $all) { return @() }
    @($all | Where-Object { $_.tag_name -match '^v[0-9]' -and -not $_.draft })
}

# **The highest version, not the first listed.** GitHub lists releases in the
# order they were created, so a 0.4.1 backport published after 0.5.0 comes
# first, and taking the first sent every fresh install to 0.4.1. The order is
# semver's, the one `install.sh` and `khora toolchain update` use, so the three
# cannot choose differently. `[version]` cannot stand in for it: it has no
# candidates at all, and `0.5.0-rc.1` is not one it can read.

# -1, 0 or 1 as identifier `a` orders against `b`. Two all-digit identifiers
# compare as numbers, of any length; a number ranks below text; text compares
# by character code, not by the culture's collation, which would put `RC`
# beside `rc`.
function Compare-Identifier([string] $a, [string] $b) {
    $aNumber = $a -cmatch '^[0-9]+$'
    $bNumber = $b -cmatch '^[0-9]+$'
    if ($aNumber -and $bNumber) {
        $a = $a.TrimStart('0')
        $b = $b.TrimStart('0')
        if ($a.Length -ne $b.Length) { return [Math]::Sign($a.Length - $b.Length) }
        return [Math]::Sign([string]::CompareOrdinal($a, $b))
    }
    if ($aNumber) { return -1 }
    if ($bNumber) { return 1 }
    [Math]::Sign([string]::CompareOrdinal($a, $b))
}

# A tag as its three numbers and its candidate part ("" for a release), or
# $null when it is not a version; one of those cannot be ordered and is passed
# over. Build metadata (`+...`) is read and ignored.
function Read-Version([string] $tag) {
    $shape = '^v(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)(-([^+]+))?(\+.+)?$'
    if (-not ($tag -cmatch $shape)) { return $null }
    $candidate = if ($Matches[5]) { $Matches[5] } else { "" }
    @{ Numbers = @($Matches[1], $Matches[2], $Matches[3]); Candidate = $candidate }
}

# -1, 0 or 1 as version `a` orders against `b`: the numbers, then a candidate
# before its release, then the candidate parts one by one, fewer parts first.
function Compare-Version($a, $b) {
    for ($i = 0; $i -lt 3; $i++) {
        $order = Compare-Identifier $a.Numbers[$i] $b.Numbers[$i]
        if ($order -ne 0) { return $order }
    }
    if (-not $a.Candidate -or -not $b.Candidate) {
        return [Math]::Sign([int](-not $a.Candidate) - [int](-not $b.Candidate))
    }
    $x = $a.Candidate.Split('.')
    $y = $b.Candidate.Split('.')
    for ($i = 0; $i -lt [Math]::Min($x.Count, $y.Count); $i++) {
        $order = Compare-Identifier $x[$i] $y[$i]
        if ($order -ne 0) { return $order }
    }
    [Math]::Sign($x.Count - $y.Count)
}

# The highest tag among `releases`, or $null when none is a version. Two of
# equal precedence (only `+build` differs) keep the one listed first.
function Highest($releases) {
    $best = $null
    $bestVersion = $null
    foreach ($release in $releases) {
        $version = Read-Version $release.tag_name
        if (-not $version) { continue }
        if (-not $best -or (Compare-Version $version $bestVersion) -gt 0) {
            $best = $release.tag_name
            $bestVersion = $version
        }
    }
    $best
}

if ($Version) {
    $tag = "v" + $Version.TrimStart("v")
} elseif ($Pre) {
    $tag = Highest (Toolchains $Repo)
    if (-not $tag) { Fail "nothing has been released yet.`nSee https://github.com/$Repo/releases" }
} else {
    $toolchains = Toolchains $Repo
    $tag = Highest @($toolchains | Where-Object { -not $_.prerelease })
    if (-not $tag) {
        # Distinguish "nothing at all" from "candidates only", because the two
        # want different things from the reader.
        $newest = Highest $toolchains
        if ($newest) {
            Fail @"
no stable release yet. The newest is $newest, which is a candidate.

Install it with:

    irm https://raw.githubusercontent.com/$Repo/main/installrc.ps1 | iex

Or from here, with -Pre.
"@
        }
        Fail "nothing has been released yet.`nSee https://github.com/$Repo/releases"
    }
}
$number = $tag.TrimStart("v")
$candidate = $number.Contains("-")

$name = "khora-$number-$triple"
$bundle = "$name.zip"
$base = "https://github.com/$Repo/releases/download/$tag"

if ($candidate) {
    Write-Host "Khora $number for $triple  (a release candidate)"
} else {
    Write-Host "Khora $number for $triple"
}

# What a release holds, for the old release's parts the new one may not have;
# `install.sh` says why this is a list. `bin` is apart because it moves first
# and comes back last.
$others = @("std", "targets", "licenses", "LICENSE-MIT", "LICENSE-APACHE", "README")

$work = Join-Path ([System.IO.Path]::GetTempPath()) ("khora-" + [guid]::NewGuid())
New-Item -ItemType Directory -Path $work | Out-Null
$stage = $null
$lock = $null
$keepStage = $false
$oldVersion = ""
$kept = $false
$wasDefault = ""
try {
    Write-Host "  downloading"
    try {
        # `-UseBasicParsing`, or Windows PowerShell 5.1 hands the answer to
        # Internet Explorer's parser, which stops to ask first or is not there.
        Invoke-WebRequest "$base/$bundle" -OutFile (Join-Path $work $bundle) -UseBasicParsing
        Invoke-WebRequest "$base/$bundle.sha256" -OutFile (Join-Path $work "$bundle.sha256") -UseBasicParsing
    } catch {
        # `/releases/tag/<tag>`, not `/releases/<tag>`, which 404s. And the
        # second sentence, because the likeliest reason to be here is not a
        # missing platform: it is a release whose artifacts are still being
        # built, which is the window the draft-first flow exists to close.
        Fail @"
no build for $triple in $tag yet.

If that release was just created, its artifacts are still building -- try again
in a few minutes. Otherwise this platform was not published for it.

See https://github.com/$Repo/releases/tag/$tag for what is there.
"@
    }

    Write-Host "  verifying"
    $expected = (Get-Content (Join-Path $work "$bundle.sha256") -Raw).Split()[0].ToLower()
    $actual = (Get-FileHash (Join-Path $work $bundle) -Algorithm SHA256).Hash.ToLower()
    if ($expected -ne $actual) {
        Fail "checksum mismatch:`n  expected $expected`n  got      $actual`nThe download is not what the release says it is. Do not use it."
    }

    Write-Host "  unpacking into $Home_"
    New-Item -ItemType Directory -Path $Home_ -Force | Out-Null
    # Absolute: it goes into the PATH, and .NET resolves a relative one
    # against the directory the process started in, not the current one.
    $Home_ = Convert-Path -LiteralPath $Home_
    $oldBin = Join-Path $Home_ "bin"
    # Somebody else's `bin` is not this script's to replace.
    if ((Test-Path -LiteralPath $oldBin) -and -not (Test-Path -LiteralPath (Join-Path $oldBin "khora.exe"))) {
        Fail "$oldBin exists and has no khora.exe in it, so $Home_ is not a Khora install, and installing there would replace that bin. Choose another directory with -To."
    }
    # Nor their README or LICENSE-MIT where there is no `bin`; `install.sh`
    # says what marks an install that lost its `bin` as Khora's.
    $readme = Join-Path $Home_ "README"
    $ours = (Test-Path -LiteralPath $oldBin) -or
        (Get-ChildItem -LiteralPath $Home_ -Force -Filter ".installing*") -or
        ((Test-Path -LiteralPath $readme -PathType Leaf) -and (Get-Content -LiteralPath $readme -TotalCount 1) -match '^Khora ')
    foreach ($part in $others) {
        if (-not $ours -and (Test-Path -LiteralPath (Join-Path $Home_ $part))) {
            Fail "$(Join-Path $Home_ $part) is there and no khora.exe is, so $Home_ is not a Khora install, and installing there would replace it. Choose another directory with -To."
        }
    }
    # Unpacked beside what it replaces, so that every move below is a rename on
    # one drive rather than a copy that can run out of room halfway.
    $stage = Join-Path $Home_ (".installing-" + [guid]::NewGuid().ToString("N").Substring(0, 8))
    New-Item -ItemType Directory -Path $stage | Out-Null
    Expand-Archive -Path (Join-Path $work $bundle) -DestinationPath $stage -Force
    $new = Join-Path $stage $name
    if (-not (Test-Path -LiteralPath (Join-Path (Join-Path $new "bin") "khora.exe"))) {
        Fail "$bundle holds no $name\bin\khora.exe, so it is not a Khora release"
    }
    foreach ($item in Get-ChildItem -LiteralPath $new -Force) {
        if ($item.Name -ne "bin" -and $others -notcontains $item.Name) { $others += $item.Name }
    }

    # One replacement at a time, as in `install.sh`: two at once end with a
    # `std` inside a `std`. Windows drops the hold when a process ends, however
    # it ends, so there is no stale one to recognize.
    $lockPath = Join-Path $Home_ ".installing.lock"
    for ($tries = 0; -not $lock; $tries++) {
        try {
            $lock = [System.IO.File]::Open($lockPath, "OpenOrCreate", "ReadWrite", "None")
        } catch {
            if ($tries -ge 30) { Fail "another install into $Home_ is under way: $($_.Exception.Message)" }
            Start-Sleep -Seconds 1
        }
    }

    # The version being replaced, from the first line of the README that a
    # release carries. It becomes a directory's name, so anything but a version
    # is no answer.
    if ((Test-Path -LiteralPath $oldBin) -and (Test-Path -LiteralPath $readme)) {
        $first = Get-Content -LiteralPath $readme -TotalCount 1
        if ($first -match '^Khora ([0-9][0-9A-Za-z.+-]*) ') { $oldVersion = $Matches[1] }
    }
    $toolchains = Join-Path $Home_ "toolchains"
    $keepAt = Join-Path $toolchains $oldVersion
    # Whether this is the directory `khora` reads toolchains from; under
    # another `-To`, one kept here would be found by nothing.
    $reads = if ($env:KHORA_HOME) { $env:KHORA_HOME }
             elseif ($env:USERPROFILE) { Join-Path $env:USERPROFILE ".khora" }
             else { "" }
    $isHome = (Test-Path -LiteralPath $toolchains) -or
        ($reads -and ([System.IO.Path]::GetFullPath($reads).TrimEnd("\", "/") -eq $Home_.TrimEnd("\", "/")))
    $keep = $oldVersion -and $oldVersion -ne $number -and $isHome -and -not (Test-Path -LiteralPath $keepAt)

    # **Replaced rather than merged, and by renames alone**: a leftover file
    # from an older release is a file the new compiler was never tested
    # against. This used to delete the whole directory, which also holds every
    # other toolchain, the default, the package store and the cache. The old
    # parts are moved aside until the new ones are in place, so a failure can
    # be undone, and on Windows one is ordinary: a running `khora.exe`, such as
    # an editor's language server, cannot be moved.
    $old = Join-Path $stage "old"
    $default = Join-Path $Home_ "default"
    $asideDefault = Join-Path $stage "default"
    $placed = @()
    try {
        New-Item -ItemType Directory -Path $old | Out-Null
        foreach ($part in @("bin") + $others) {
            $from = Join-Path $Home_ $part
            if (Test-Path -LiteralPath $from) { Move-Item -LiteralPath $from -Destination (Join-Path $old $part) }
        }
        # A default left from before would run in place of what was just
        # installed, in every directory with no pin.
        if (Test-Path -LiteralPath $default) { Move-Item -LiteralPath $default -Destination $asideDefault }
        foreach ($part in $others + @("bin")) {
            $from = Join-Path $new $part
            if (Test-Path -LiteralPath $from) {
                Move-Item -LiteralPath $from -Destination (Join-Path $Home_ $part)
                $placed += $part
            }
        }
        # The version replaced may be what a project is pinned to.
        if ($keep) {
            New-Item -ItemType Directory -Path $toolchains -Force | Out-Null
            Move-Item -LiteralPath $old -Destination $keepAt
            $kept = $true
        }
    } catch {
        $why = $_.Exception.Message
        try {
            foreach ($part in $placed) {
                Move-Item -LiteralPath (Join-Path $Home_ $part) -Destination (Join-Path $new $part)
            }
            foreach ($part in $others + @("bin")) {
                $from = Join-Path $old $part
                if (Test-Path -LiteralPath $from) { Move-Item -LiteralPath $from -Destination (Join-Path $Home_ $part) }
            }
            if (Test-Path -LiteralPath $asideDefault) { Move-Item -LiteralPath $asideDefault -Destination $default }
            # A move to another drive is a copy, and half of one would pass for
            # the kept version the next time.
            if ($keep -and (Test-Path -LiteralPath $keepAt)) { Remove-Item -LiteralPath $keepAt -Recurse -Force }
            if ($keep -and -not (Get-ChildItem -LiteralPath $toolchains -Force -ErrorAction SilentlyContinue)) {
                Remove-Item -LiteralPath $toolchains -ErrorAction SilentlyContinue
            }
        } catch {
            $keepStage = $true
            Fail "could not replace what is in ${Home_}: $why`nIt could not all be put back either. The parts not put back are in ${old}; move them into $Home_"
        }
        Fail "could not replace what is in ${Home_}: $why`nIt is as it was. If a khora is running, an editor's language server included, close it and try again."
    }
    if (Test-Path -LiteralPath $asideDefault) {
        $wasDefault = "$(Get-Content -LiteralPath $asideDefault -TotalCount 1)".Trim()
    }
} finally {
    Remove-Item -Recurse -Force $work -ErrorAction SilentlyContinue
    if ($stage -and -not $keepStage) {
        Remove-Item -LiteralPath $stage -Recurse -Force -ErrorAction SilentlyContinue
    }
    if ($lock) {
        $lock.Dispose()
        Remove-Item -LiteralPath $lockPath -Force -ErrorAction SilentlyContinue
    }
}

$bin = Join-Path $Home_ "bin"
$onPath = ($env:PATH -split ";") -contains $bin

# The user's own PATH, not the machine's: this needs no administrator and
# affects nobody else on the box.
$current = [Environment]::GetEnvironmentVariable("PATH", "User")
$inUserPath = $current -like "*$bin*"
if (-not $onPath -and -not $NoModifyPath -and -not $inUserPath) {
    [Environment]::SetEnvironmentVariable("PATH", "$bin;$current", "User")
    Write-Host "  added $bin to your PATH"
    $inUserPath = $true
}

Write-Host ""
Write-Host "Installed. Khora $number"
if ($kept) {
    Write-Host ""
    Write-Host "  Khora $oldVersion, which this replaces, is kept for projects pinned to it."
    Write-Host "  To delete it: khora toolchain remove $oldVersion"
} elseif ($oldVersion -and $oldVersion -ne $number -and -not $isHome) {
    Write-Host ""
    Write-Host "  This replaced Khora $oldVersion. A project pinned to it needs:"
    Write-Host "    khora toolchain install $oldVersion"
}
if ($wasDefault -and $wasDefault -ne $number) {
    Write-Host ""
    Write-Host "  Your default was Khora $wasDefault. A directory with no pin runs"
    Write-Host "  $number from here on. To go back: khora toolchain default $wasDefault"
}
if (-not $onPath) {
    Write-Host ""
    # A new terminal finds it only when the PATH it starts with has it.
    if ($inUserPath) {
        Write-Host "  Open a new terminal, or for this one:"
    } else {
        Write-Host "  khora is not on your PATH, and -NoModifyPath leaves that to you:"
    }
    Write-Host "    `$env:PATH = `"$bin;`$env:PATH`""
}
Write-Host ""
Write-Host "  khora --help             what it can do"
Write-Host "  khora build .            compile the package in this directory"
# Before 0.5 there is no `khora toolchain update`, and `khora update` is it.
if ($number -match '^0\.[0-4]\.') {
    Write-Host "  khora update             get the next release, when there is one"
} else {
    Write-Host "  khora toolchain update   get the next release, when there is one"
}
if ($candidate) {
    Write-Host ""
    Write-Host "  This is a candidate. Please report what breaks:"
    Write-Host "    https://github.com/$Repo/issues"
}
Write-Host ""
if ($inUserPath) {
    # The PATH is one value with no room for a mark, so the entry is removed by
    # what it is.
    Write-Host "  Uninstall in two steps:"
    Write-Host "    1. Remove-Item -Recurse -Force '$Home_'"
    Write-Host "    2. take $bin out of your PATH:"
    Write-Host "       [Environment]::SetEnvironmentVariable('PATH', ((([Environment]::GetEnvironmentVariable('PATH', 'User')) -split ';' -ne '$bin') -join ';'), 'User')"
} else {
    Write-Host "  Uninstall with: Remove-Item -Recurse -Force '$Home_'"
}

# Said last, so that it is known before the first build and not lost above the
# rest. Not a refusal: somebody may be installing here to build elsewhere. And
# nothing is installed for them, because that needs an administrator. The
# compiler prints the same command (`linker_command` in the Rust source): the
# workload is the C runtime and the system libraries, and the second component
# is the clang the workload leaves out.
if (-not (Get-Command clang -ErrorAction SilentlyContinue)) {
    Write-Host ""
    Write-Host "  One thing is missing: ``khora build`` links programs with clang, and it was"
    Write-Host "  not found on PATH. If the Visual Studio Build Tools are already installed,"
    Write-Host "  add their `"C++ Clang Compiler for Windows`" component in the Visual Studio"
    Write-Host "  Installer. If not, run the command below. Then build from the"
    Write-Host "  x64 Native Tools Command Prompt for VS 2022, which has clang on its PATH."
    Write-Host ""
    Write-Host '    winget install Microsoft.VisualStudio.2022.BuildTools --override "--passive --wait --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended --add Microsoft.VisualStudio.Component.VC.Llvm.Clang"'
}
