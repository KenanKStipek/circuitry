# Installs electricity, Circuitry's runner, on Windows: for the current user, without administrator rights.
#
#   irm https://raw.githubusercontent.com/kenankstipek/circuitry/main/scripts/install.ps1 | iex
#
# -Version  a release other than the newest, by its number
# -From     a folder that has the release's .zip and .zip.sha256, instead of GitHub
param(
    [string]$Version = $env:CIRCUITRY_VERSION,
    [string]$From
)

& {
    $ErrorActionPreference = 'Stop'
    $ProgressPreference = 'SilentlyContinue' # Windows PowerShell downloads many times slower with its bar.
    [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
    $repository = 'KenanKStipek/circuitry'

    # (A 32-bit PowerShell sees what it runs as in the first, and the machine in the second.)
    $processor = if ($env:PROCESSOR_ARCHITEW6432) { $env:PROCESSOR_ARCHITEW6432 } else { $env:PROCESSOR_ARCHITECTURE }
    $target = switch ($processor) {
        'AMD64' { 'x86_64-pc-windows-msvc' }
        'ARM64' { 'aarch64-pc-windows-msvc' }
        default { throw "electricity has no build for this processor ($processor)." }
    }

    if (-not $Version) {
        $Version = (Invoke-RestMethod "https://api.github.com/repos/$repository/releases/latest").tag_name
    }
    $Version = $Version -replace '^v', ''
    # A pre-release's archives have Cargo's spelling of the version: 0.3.0-rc.1 for 0.3.0rc1.
    $name = "electricity-$($Version -replace '(\d)rc(\d+)$', '$1-rc.$2')-$target"

    $work = Join-Path ([IO.Path]::GetTempPath()) ([IO.Path]::GetRandomFileName())
    New-Item -ItemType Directory $work | Out-Null
    try {
        $zip = Join-Path $work "$name.zip"
        foreach ($file in "$name.zip", "$name.zip.sha256") {
            $to = Join-Path $work $file
            if ($From) {
                Copy-Item (Join-Path $From $file) $to
            } else {
                Invoke-WebRequest "https://github.com/$repository/releases/download/v$Version/$file" -OutFile $to -UseBasicParsing
            }
        }
        $expected = ((Get-Content "$zip.sha256" -Raw).Trim() -split '\s+')[0]
        if ((Get-FileHash $zip -Algorithm SHA256).Hash -ne $expected) {
            throw "$name.zip is not the file that the release has a checksum for. Nothing was installed."
        }
        Expand-Archive $zip $work

        $bin = Join-Path $env:LOCALAPPDATA 'Programs\Circuitry\bin'
        New-Item -ItemType Directory -Force $bin | Out-Null
        $exe = Join-Path $bin 'electricity.exe'
        # A program that is running can't be replaced, but it can be renamed.
        Remove-Item "$exe.old" -Force -ErrorAction SilentlyContinue
        $before = Test-Path $exe
        if ($before) { Move-Item $exe "$exe.old" -Force }
        try {
            Copy-Item (Join-Path $work "$name\electricity.exe") $exe
        } catch {
            if ($before) { Move-Item "$exe.old" $exe -Force }
            throw
        }
        Remove-Item "$exe.old" -Force -ErrorAction SilentlyContinue
    } finally {
        Remove-Item $work -Recurse -Force -ErrorAction SilentlyContinue
    }

    # The user's own part of Path, as it is written: SetEnvironmentVariable would write %USERPROFILE% in it out.
    $key = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey('Environment')
    $path = [string]$key.GetValue('Path', '', 'DoNotExpandEnvironmentNames')
    $folders = @($path -split ';' | Where-Object { $_ })
    if ($folders -notcontains $bin) {
        $key.SetValue('Path', (($folders + $bin) -join ';'), 'ExpandString')
        # Has Windows tell the running programs that there is something new.
        [Environment]::SetEnvironmentVariable('CIRCUITRY_INSTALLER', $null, 'User')
    }
    $key.Close()
    if (($env:Path -split ';') -notcontains $bin) { $env:Path = "$env:Path;$bin" }

    Write-Host "electricity $Version is in $bin"
    Write-Host 'Try: electricity --help   (a terminal that is already open elsewhere has to be opened again to find it)'
}
