# Install one pinned CSharpX release for this user. No elevation required.
param(
    [string] $AssetDir,
    [switch] $WithLLVM,
    [switch] $NoModifyPath
)

& {
    $ErrorActionPreference = 'Stop'
    $ProgressPreference = 'SilentlyContinue'
    $version = '0.19.0-alpha.1'
    $release = "https://github.com/CSharpX/csharpx-lang/releases/download/v$version"
    $stem = "csharpx-sdk-$version-x86_64-pc-windows-msvc"
    $archive = "$stem.zip"
    if ($env:OS -ne 'Windows_NT' -or $env:PROCESSOR_ARCHITECTURE -ne 'AMD64') {
        throw 'Run this installer with 64-bit PowerShell on Windows x64.'
    }
    $root = Join-Path $env:LOCALAPPDATA 'CSharpX'
    $sdk = Join-Path $root $version
    $bin = Join-Path $sdk 'bin'
    $stage = Join-Path $root ([IO.Path]::GetRandomFileName())

    function Get-Asset([string]$Name) {
        $file = Join-Path $stage $Name
        if ($AssetDir) {
            Copy-Item -LiteralPath (Join-Path $AssetDir $Name) -Destination $file
        } else {
            Invoke-WebRequest -UseBasicParsing -Uri "$release/$Name" -OutFile $file
        }
    }

    function Move-StagedDirectory([string]$Source, [string]$Destination) {
        # Immediately after extraction or doctor, Windows can still hold a
        # handle in the staged tree. Retry only the same atomic rename.
        $waits = @(100, 200, 400, 800, 1600, 2000)
        for ($attempt = 0; ; $attempt++) {
            try {
                [IO.Directory]::Move($Source, $Destination)
                return
            } catch {
                $cause = $_.Exception.GetBaseException()
                $code = $cause.HResult -band 65535
                if ($attempt -ge $waits.Count -or $code -notin @(5, 32, 33) -or
                    [IO.Directory]::Exists($Destination) -or [IO.File]::Exists($Destination) -or
                    -not [IO.Directory]::Exists($Source)) {
                    throw
                }
                Start-Sleep -Milliseconds $waits[$attempt]
            }
        }
    }

    function Get-Toolchain([string]$Destination) {
        $build = '20261202'
        $name = "llvm-mingw-$build-ucrt-x86_64"
        $hash = '89853ceeae5863c9e69b13576d0da910b586aff5b250a3a4c2951cd71b497158'
        $zip = Join-Path $stage "$name.zip"
        $url = "https://github.com/mstorsjo/llvm-mingw/releases/download/$build/$name.zip"
        if ($AssetDir -and (Test-Path -LiteralPath (Join-Path $AssetDir "$name.zip"))) {
            Copy-Item -LiteralPath (Join-Path $AssetDir "$name.zip") -Destination $zip
        } else {
            Write-Host "Downloading LLVM-MinGW $build (191 MB)..."
            Invoke-WebRequest -UseBasicParsing -Uri $url -OutFile $zip
        }
        if ((Get-FileHash -Algorithm SHA256 -LiteralPath $zip).Hash -ne $hash) {
            throw "SHA-256 mismatch for $name.zip."
        }
        # System tar handles the long paths in the upstream ZIP on Windows 10/11.
        & "$env:SystemRoot\System32\tar.exe" -xf $zip -C $stage
        if ($LASTEXITCODE -ne 0) { throw "Could not extract $name.zip." }
        Move-StagedDirectory (Join-Path $stage $name) $Destination
    }

    function Add-UserPath {
        # Keep unexpanded entries such as %USERPROFILE% intact.
        $key = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey('Environment')
        try {
            $raw = $key.GetValue('Path', '', [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
            if (($raw -split ';') -notcontains $bin) {
                $value = if ($raw) { "$bin;$raw" } else { $bin }
                $key.SetValue('Path', $value, [Microsoft.Win32.RegistryValueKind]::ExpandString)
            }
        } finally {
            $key.Dispose()
        }
        if (($env:Path -split ';') -notcontains $bin) {
            $env:Path = "$bin;$env:Path"
        }
    }

    Write-Host "Checking CSharpX $version (Windows x64)..."
    [IO.Directory]::CreateDirectory($root) | Out-Null
    New-Item -ItemType Directory -Path $stage | Out-Null
    try {
        Get-Asset 'SHA256SUMS'
        $pattern = '^([a-fA-F0-9]{64})\s+' + [regex]::Escape($archive) + '$'
        $lines = @(Select-String -LiteralPath (Join-Path $stage 'SHA256SUMS') -CaseSensitive -Pattern $pattern)
        if ($lines.Count -ne 1) { throw "Expected exactly one checksum for $archive." }
        Get-Asset $archive
        $zip = Join-Path $stage $archive
        if ((Get-FileHash -Algorithm SHA256 -LiteralPath $zip).Hash -ne $lines[0].Matches[0].Groups[1].Value) {
            throw "SHA-256 mismatch for $archive."
        }

        Add-Type -AssemblyName System.IO.Compression.FileSystem
        [IO.Compression.ZipFile]::ExtractToDirectory($zip, $stage)
        $unpacked = Join-Path $stage $stem
        $compiler = Join-Path $unpacked 'bin\csxx.exe'
        $actual = & $compiler --version
        if ($LASTEXITCODE -ne 0 -or $actual -ne "csxx $version") {
            throw "Cannot run csxx $version on this host."
        }
        # An existing copy may contain user edits to the bundled examples.
        $exists = Test-Path -LiteralPath $sdk
        if ($exists) {
            $installed = Join-Path $bin 'csxx.exe'
            if (((Get-Item -LiteralPath $sdk).Attributes -band [IO.FileAttributes]::ReparsePoint) -or
                !(Test-Path -LiteralPath $installed -PathType Leaf) -or
                (Get-FileHash -LiteralPath $installed).Hash -ne (Get-FileHash -LiteralPath $compiler).Hash) {
                throw "Another SDK already exists at $sdk."
            }
        }

        $private = Join-Path $sdk 'toolchain'
        $driver = 'bin\x86_64-w64-mingw32-clang.exe'
        $addToolchain = $WithLLVM -and !(Test-Path -LiteralPath $private)
        if ($addToolchain) {
            $toolchain = Join-Path $unpacked 'toolchain'
            Get-Toolchain $toolchain
            if (!(Test-Path -LiteralPath (Join-Path $toolchain $driver) -PathType Leaf)) {
                throw 'LLVM-MinGW driver missing from the archive.'
            }
        } elseif ($exists) {
            if ($WithLLVM -and !(Test-Path -LiteralPath (Join-Path $private $driver) -PathType Leaf)) {
                throw "Another directory already exists at $private."
            }
            $compiler = $installed
        }
        & $compiler doctor
        if ($LASTEXITCODE -ne 0) {
            throw 'Retry with -WithLLVM, or install LLVM (Clang 15+ on PATH), Visual Studio C++ Build Tools and the Windows SDK and use Developer PowerShell.'
        }
        if (!$exists) {
            Move-StagedDirectory $unpacked $sdk
        } elseif ($addToolchain) {
            Move-StagedDirectory $toolchain $private
        }
    } finally {
        Remove-Item -LiteralPath $stage -Recurse -Force
    }
    Write-Host "Installed $bin\csxx.exe"
    if ($NoModifyPath) {
        Write-Host "Add $bin to PATH to run csxx."
    } else {
        Add-UserPath
        Write-Host 'Updated PATH in this terminal and for future sign-ins.'
    }
    Write-Host "Try: csxx new HelloWorld"
    Write-Host "     csxx run HelloWorld"
}
