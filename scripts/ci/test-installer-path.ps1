# Tests that a Windows installer puts `imperium` on the PATH once and that uninstall takes off only
# that entry: test-installer-path.ps1 -Installer <path to -setup.exe or .msi>
# The -setup.exe changes the user PATH, the .msi the machine PATH. This installs and uninstalls
# Imperium and rewrites that PATH, which it puts back after each variant; the other PATH must not
# change. Run it, elevated for the .msi, on a throwaway CI runner only.
param([Parameter(Mandatory = $true)][string]$Installer)

$ErrorActionPreference = 'Stop'
$Installer = (Resolve-Path -LiteralPath $Installer).Path
$isMsi = [IO.Path]::GetExtension($Installer) -eq '.msi'
$machineEnvironment = [Microsoft.Win32.Registry]::LocalMachine.OpenSubKey(
    'SYSTEM\CurrentControlSet\Control\Session Manager\Environment', $isMsi)
$userEnvironment = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey('Environment')
# The PATH this installer changes, and the one it must leave alone.
$environment, $otherEnvironment = if ($isMsi) { $machineEnvironment, $userEnvironment }
else { $userEnvironment, $machineEnvironment }

# TEMP may be a short name (C:\Users\RUNNER~1\...), while `where` answers with the long one.
Add-Type -Namespace Imperium -Name Native -MemberDefinition @'
[DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
public static extern uint GetLongPathNameW(string shortPath, System.Text.StringBuilder longPath, uint size);
'@
function Get-LongPath($path) {
    $long = [Text.StringBuilder]::new(32768)
    if ([Imperium.Native]::GetLongPathNameW($path, $long, $long.Capacity) -eq 0) {
        throw "no long name for '$path': error $([Runtime.InteropServices.Marshal]::GetLastWin32Error())"
    }
    $long.ToString()
}
$temp = Get-LongPath $env:TEMP

function Read-RawPath($key = $environment) {
    if ($key.GetValueNames() -notcontains 'Path') { return @{ Kind = 'none'; Value = '' } }
    @{
        Kind  = "$($key.GetValueKind('Path'))"
        Value = $key.GetValue('Path', '', 'DoNotExpandEnvironmentNames')
    }
}

function Write-RawPath($state) {
    if ($state.Kind -eq 'none') { $environment.DeleteValue('Path', $false) }
    else { $environment.SetValue('Path', $state.Value, [Microsoft.Win32.RegistryValueKind]$state.Kind) }
}

function Assert-RawPath($kind, $value, $what) {
    $now = Read-RawPath
    if ($now.Kind -ne $kind -or $now.Value -cne $value) {
        throw "$what`: expected $kind '$value', found $($now.Kind) '$($now.Value)'"
    }
}

# Waits for the process itself, not for anything it may leave running.
function Invoke-Setup($file, $arguments) {
    $process = Start-Process -FilePath $file -ArgumentList $arguments -PassThru
    $null = $process.Handle
    if (-not $process.WaitForExit(600000)) { throw "$file did not finish" }
    if ($process.ExitCode -ne 0) { throw "$file exited with $($process.ExitCode)" }
}

# /D= and _?= must come last and unquoted.
function Install-Imperium($dir) { Invoke-Setup $Installer @('/S', "/D=$dir") }
function Uninstall-Imperium($dir) { Invoke-Setup (Join-Path $dir 'uninstall.exe') @('/S', "_?=$dir") }

# What a shell started now would get: the machine PATH then the user PATH, from the registry.
function Test-NewShell($dir) {
    $saved = $env:Path
    $savedHome = $env:IMPERIUM_HOME
    try {
        $env:Path = [Environment]::GetEnvironmentVariable('Path', 'Machine') + ';' +
            [Environment]::GetEnvironmentVariable('Path', 'User')
        $env:IMPERIUM_HOME = Join-Path $env:TEMP "imperium-path-home-$PID"
        $found = @(cmd /d /c 'where imperium')
        if ($found[0] -ne (Join-Path $dir 'imperium.exe')) {
            throw "a new shell resolves '$($found[0])', not the imperium.exe in '$dir'"
        }
        cmd /d /c 'imperium --version'
        if ($LASTEXITCODE -ne 0) { throw 'imperium --version failed' }

        # Written as a file: `config set` is the user's own call, and it is refused on a hosted
        # runner, whose processes a system service started.
        $configDir = Join-Path $env:IMPERIUM_HOME 'config'
        $null = New-Item -ItemType Directory -Force $configDir
        [IO.File]::WriteAllText((Join-Path $configDir 'config.toml'), "[daemon]`nport = 4567`n")
        $port = @(cmd /d /c 'imperium config get daemon.port 2>&1') -join "`n"
        if ($LASTEXITCODE -ne 0 -or $port -notmatch '4567') {
            throw "config get did not read the config file: '$port'"
        }
        # Set, unset and unknown.
        foreach ($key in 'daemon.port', 'policy.personality', 'no.such.key') {
            $get = @(cmd /d /c "imperium config get $key 2>&1") -join "`n"
            $getStatus = $LASTEXITCODE
            $explain = @(cmd /d /c "imperium config explain $key 2>&1") -join "`n"
            if ($get -cne $explain -or $getStatus -ne $LASTEXITCODE) {
                throw "config get $key ($getStatus) '$get' differs from explain ($LASTEXITCODE) '$explain'"
            }
        }
    }
    finally {
        $env:Path = $saved
        $env:IMPERIUM_HOME = $savedHome
    }
}

# $base: the PATH the runner had, plus entries that must survive.
function Test-SetupExe($base) {
    $cases = @(
        @{ Kind = 'ExpandString'; Tail = '' },
        @{ Kind = 'String'; Tail = ';' }
    )
    foreach ($case in $cases) {
        $kind = $case.Kind
        $before = $base + $case.Tail
        $dir = Join-Path $temp "imperium-path-test-$PID-$kind"
        Write-RawPath @{ Kind = $kind; Value = $before }
        try {
            foreach ($round in 1..3) { Install-Imperium $dir }
            $added = if ($case.Tail) { "$before$dir;" } else { "$before;$dir" }
            Assert-RawPath $kind $added 'after three installs'
            Test-NewShell $dir

            Uninstall-Imperium $dir
            Assert-RawPath $kind $before 'after uninstall'
        }
        finally { Write-RawPath $original }
    }

    # An entry the user added for the same folder is neither doubled nor removed.
    $dir = Join-Path $temp "imperium-path-test-$PID-own"
    $own = "$base;$dir"
    Write-RawPath @{ Kind = 'ExpandString'; Value = $own }
    Install-Imperium $dir
    Assert-RawPath 'ExpandString' $own 'installing over the user''s own entry'
    Uninstall-Imperium $dir
    Assert-RawPath 'ExpandString' $own 'uninstalling with the user''s own entry'
}

# A stand-in for an earlier per-user install: its registry and login entries, a data folder, and an
# uninstall.exe that removes what the real one removes, the daemon's login entry included.
function New-PerUserInstall($dir) {
    $null = New-Item -ItemType Directory -Force (Join-Path $dir 'data')
    [IO.File]::WriteAllText((Join-Path $dir 'data\keep.txt'), 'keep')
    foreach ($name in 'imperium-desktop.exe', 'imperium.exe') {
        [IO.File]::WriteAllText((Join-Path $dir $name), 'old')
    }
    $source = Join-Path $env:TEMP "imperium-old-uninstall-$PID.cs"
    [IO.File]::WriteAllText($source, @'
using System;
using System.IO;
using Microsoft.Win32;
static class Old {
    static int Main(string[] args) {
        if (args.Length == 0 || args[0] != "/S") return 1;
        var dir = AppDomain.CurrentDomain.BaseDirectory;
        File.Delete(Path.Combine(dir, "imperium-desktop.exe"));
        File.Delete(Path.Combine(dir, "imperium.exe"));
        using (var run = Registry.CurrentUser.OpenSubKey(@"Software\Microsoft\Windows\CurrentVersion\Run", true))
            run.DeleteValue("Imperium", false);
        Registry.CurrentUser.DeleteSubKeyTree(@"Software\Microsoft\Windows\CurrentVersion\Uninstall\Imperium", false);
        return 0;
    }
}
'@)
    $compiler = Join-Path $env:SystemRoot 'Microsoft.NET\Framework64\v4.0.30319\csc.exe'
    & $compiler /nologo "/out:$(Join-Path $dir 'uninstall.exe')" $source
    if ($LASTEXITCODE -ne 0) { throw 'could not build the stand-in uninstaller' }
    $key = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey(
        'Software\Microsoft\Windows\CurrentVersion\Uninstall\Imperium')
    $key.SetValue('InstallLocation', "`"$dir`"")
    $key.SetValue('UninstallString', "`"$dir\uninstall.exe`"")
    $key.Close()
}

# With no /D=, the -setup.exe installs under Program Files and moves a per-user install there.
function Test-PerMachine($base) {
    $old = Join-Path $temp "imperium-per-user-$PID"
    $new = Join-Path $env:ProgramFiles 'Imperium'
    $run = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey(
        'Software\Microsoft\Windows\CurrentVersion\Run')
    Write-RawPath @{ Kind = 'ExpandString'; Value = $base }
    New-PerUserInstall $old
    $run.SetValue('Imperium', "`"$old\imperium-core.exe`"")
    $run.SetValue('Imperium update check', "$old\imperium-desktop.exe --update-check")
    try {
        Invoke-Setup $Installer @('/S')
        foreach ($name in 'imperium-desktop.exe', 'imperium-core.exe', 'imperium.exe') {
            if (-not (Test-Path -LiteralPath (Join-Path $new $name))) { throw "$name is not in $new" }
        }
        foreach ($name in 'imperium-desktop.exe', 'imperium.exe') {
            if (Test-Path -LiteralPath (Join-Path $old $name)) { throw "the per-user $name is still there" }
        }
        if (-not (Test-Path -LiteralPath (Join-Path $old 'data\keep.txt'))) { throw 'the data was removed' }
        if ([Microsoft.Win32.Registry]::CurrentUser.OpenSubKey(
                'Software\Microsoft\Windows\CurrentVersion\Uninstall\Imperium')) {
            throw 'the per-user uninstall entry is still there'
        }
        if ($run.GetValue('Imperium') -ne "`"$new\imperium-core.exe`"") {
            throw "the daemon's login entry is '$($run.GetValue('Imperium'))'"
        }
        if ($run.GetValue('Imperium update check') -ne "$new\imperium-desktop.exe --update-check") {
            throw "the update login entry is '$($run.GetValue('Imperium update check'))'"
        }
        $menu = Join-Path ([Environment]::GetFolderPath('CommonPrograms')) 'Imperium.lnk'
        if (-not (Test-Path -LiteralPath $menu)) { throw 'no Start menu entry' }
        Assert-RawPath 'ExpandString' "$base;$new" 'after moving the per-user install'
        Uninstall-Imperium $new
        Assert-RawPath 'ExpandString' $base 'after uninstalling from Program Files'
    }
    finally {
        $run.DeleteValue('Imperium', $false)
        $run.DeleteValue('Imperium update check', $false)
        Remove-Item -LiteralPath $old -Recurse -Force -ErrorAction SilentlyContinue
        Write-RawPath $original
    }
}

# Runs msiexec quietly; a failure shows the end of its log.
function Invoke-Msi($action, $package, $properties = '') {
    $log = Join-Path $env:TEMP "imperium-msi-$PID.log"
    try {
        Invoke-Setup (Join-Path $env:SystemRoot 'System32\msiexec.exe') `
            "$action `"$package`" /qn /norestart /l*v `"$log`" $properties"
    }
    catch {
        if (Test-Path -LiteralPath $log) { Get-Content -LiteralPath $log -Tail 80 | Out-Host }
        throw
    }
}

# The same package under a new product code, which Windows Installer handles as a major upgrade.
function New-UpgradeMsi($package) {
    # COM refuses the wrapped strings that commands return, hence the casts here and below.
    $copy = [string](Join-Path $env:TEMP "imperium-upgrade-$PID.msi")
    Copy-Item -LiteralPath $package -Destination $copy -Force
    $invoke = {
        param($target, $kind, $name, $arguments)
        $target.GetType().InvokeMember($name, $kind, $null, $target, $arguments)
    }
    $newCode = { [guid]::NewGuid().ToString('B').ToUpperInvariant() }
    $windowsInstaller = New-Object -ComObject WindowsInstaller.Installer
    $transact = 1
    $database = & $invoke $windowsInstaller 'InvokeMethod' 'OpenDatabase' @($copy, $transact)
    $view = & $invoke $database 'InvokeMethod' 'OpenView' `
        @("UPDATE ``Property`` SET ``Value`` = '$(& $newCode)' WHERE ``Property`` = 'ProductCode'")
    $null = & $invoke $view 'InvokeMethod' 'Execute' $null
    $null = & $invoke $view 'InvokeMethod' 'Close' $null
    $summary = & $invoke $database 'GetProperty' 'SummaryInformation' @(1)
    $packageCode = 9
    $null = & $invoke $summary 'SetProperty' 'Property' @($packageCode, [string](& $newCode))
    $null = & $invoke $summary 'InvokeMethod' 'Persist' $null
    $null = & $invoke $database 'InvokeMethod' 'Commit' $null
    # The file stays open until the last reference is gone.
    foreach ($reference in $summary, $view, $database, $windowsInstaller) {
        $null = [Runtime.InteropServices.Marshal]::FinalReleaseComObject($reference)
    }
    $copy
}

function Test-Msi($base) {
    $dir = Join-Path $env:ProgramFiles 'Imperium'
    $installed = "$base;$dir\"
    Write-RawPath @{ Kind = 'ExpandString'; Value = $base }

    Invoke-Msi '/i' $Installer
    Assert-RawPath 'ExpandString' $installed 'after a fresh .msi install'
    Test-NewShell $dir
    Invoke-Msi '/i' $Installer 'REINSTALL=ALL REINSTALLMODE=amus'
    Assert-RawPath 'ExpandString' $installed 'after a reinstall'

    $upgrade = New-UpgradeMsi $Installer
    Invoke-Msi '/i' $upgrade
    Assert-RawPath 'ExpandString' $installed 'after an upgrade'
    Test-NewShell $dir

    # An entry added behind Imperium's keeps its place too.
    $later = 'C:\imperium-path-later'
    Write-RawPath @{ Kind = 'ExpandString'; Value = "$installed;$later" }
    Invoke-Msi '/x' $upgrade
    Assert-RawPath 'ExpandString' "$base;$later" 'after uninstall'

    # A folder under %LOCALAPPDATA%, as an earlier per-user install records, becomes Program Files.
    Write-RawPath @{ Kind = 'ExpandString'; Value = $base }
    Invoke-Msi '/i' $Installer "INSTALLDIR=`"$(Join-Path $env:LOCALAPPDATA 'Imperium')`""
    Assert-RawPath 'ExpandString' $installed 'after installing over a per-user folder'
    Invoke-Msi '/x' $Installer

    # A folder that ordinary users may write to never goes on the machine PATH.
    Write-RawPath @{ Kind = 'ExpandString'; Value = $base }
    $open = Join-Path $env:SystemDrive "imperium-path-open-$PID"
    Invoke-Msi '/i' $Installer "INSTALLDIR=`"$open`""
    if (-not (Test-Path -LiteralPath (Join-Path $open 'imperium.exe'))) {
        throw "the .msi did not install into $open"
    }
    Assert-RawPath 'ExpandString' $base 'after installing outside Program Files'
    Invoke-Msi '/x' $Installer
    Assert-RawPath 'ExpandString' $base 'after uninstalling from outside Program Files'
}

$original = Read-RawPath
$other = Read-RawPath $otherEnvironment
try {
    $base = 'C:\imperium-path-seed;%USERPROFILE%\imperium-path-seed'
    if ($original.Value) { $base = $original.Value.TrimEnd(';') + ';' + $base }
    # Long enough that an NSIS string could not hold it.
    $base += ';C:\imperium-path-long\' + ('x' * 1500)

    if ($isMsi) { Test-Msi $base }
    else {
        Test-SetupExe $base
        Test-PerMachine $base
    }

    $now = Read-RawPath $otherEnvironment
    if ($now.Kind -ne $other.Kind -or $now.Value -cne $other.Value) {
        throw "the other PATH changed: it was $($other.Kind) '$($other.Value)', now $($now.Kind) '$($now.Value)'"
    }
}
finally {
    Write-RawPath $original
}
Write-Output 'installer PATH test passed'

# The last native command (an unknown key) exits 1, and a CI pwsh step ends with that status.
exit 0
