import { spawnSync } from 'node:child_process';
import path from 'node:path';
import { tryCatch } from '../pursue/result.mjs';

const WINDOWS_RUNTIME = /^[a-z]:\\.*\\(?:System32|SysWOW64|SysArm32)\\ntdll\.dll$/i;
const LOCAL_DIRECTORY = /^[a-z]:[\\/][^\x00-\x1f:]+$/i;
// Leave time inside the host's 10-second hook budget to store evidence or report failure.
const ACL_TIMEOUT_MS = 7000;
const ACL_STATUS = new Map([
  [10, 'private'],
  [11, 'directory'],
  [12, 'descriptor'],
  [13, 'identity'],
  [14, 'owner-or-empty-dacl'],
  [15, 'unsupported-ace'],
  [16, 'untrusted-ace'],
  [17, 'user-inheritance'],
]);

// Use Windows PowerShell's built-in .NET Framework APIs, without loading profiles,
// resolving account names, or passing the directory through the command parser.
const CHECK_DACL = String.raw`
$ErrorActionPreference = 'Stop'
$PSModuleAutoLoadingPreference = 'None'
$stage = 11
try {
  $directory = [Environment]::GetEnvironmentVariable('DOCTRINE_ACL_DIRECTORY')
  $attributes = [IO.File]::GetAttributes($directory)
  $directoryBit = [int][IO.FileAttributes]::Directory
  $typeBits = $directoryBit -bor [int][IO.FileAttributes]::ReparsePoint
  if (([int]$attributes -band $typeBits) -ne $directoryBit) { exit 11 }

  $stage = 12
  $sections = [Security.AccessControl.AccessControlSections]'Access, Owner'
  $security = [IO.Directory]::GetAccessControl($directory, $sections)
  [byte[]]$binary = $security.GetSecurityDescriptorBinaryForm()
  $descriptor = [Security.AccessControl.RawSecurityDescriptor]::new($binary, 0)

  $stage = 13
  $identity = [Security.Principal.WindowsIdentity]::GetCurrent()
  $userSid = $identity.User.Value
  if (!$userSid) { exit 13 }
  # LocalSystem and the built-in Administrators group.
  $trustedSids = @($userSid, 'S-1-5-18', 'S-1-5-32-544')
  $stage = 14
  $dacl = $descriptor.DiscretionaryAcl
  if ($null -eq $dacl -or $dacl.Count -eq 0 -or
      $trustedSids -notcontains $descriptor.Owner.Value) { exit 14 }

  $inheritance = [int][Security.AccessControl.AceFlags]'ObjectInherit, ContainerInherit'
  $inheritanceBits = $inheritance -bor [int][Security.AccessControl.AceFlags]'NoPropagateInherit, InheritOnly'
  $stage = 15
  $userInherits = $false
  foreach ($entry in $dacl) {
    if ($entry.AceType -ne [Security.AccessControl.AceType]::AccessAllowed) { exit 15 }
    if ($trustedSids -notcontains $entry.SecurityIdentifier.Value) { exit 16 }
    if ($entry.SecurityIdentifier.Value -eq $userSid -and
        ([int]$entry.AceFlags -band $inheritanceBits) -eq $inheritance) {
      $userInherits = $true
    }
  }
  if (!$userInherits) { exit 17 }
  exit 10
} catch {
  exit $stage
}
`;

function checkDacl(dir) {
  // Anchor the executable in the OS location already used by this process.
  // SystemRoot and PATH values supplied by the caller cannot select the binary.
  const runtime = process.report.getReport().sharedObjects.find((file) => WINDOWS_RUNTIME.test(file));
  if (!runtime) return 'runtime-discovery';
  const systemRoot = path.win32.dirname(path.win32.dirname(runtime));
  const systemDirectory = path.win32.join(systemRoot, 'System32');
  const executable = path.win32.join(systemDirectory, 'WindowsPowerShell', 'v1.0', 'powershell.exe');
  // Only the static script is encoded. The target is a literal environment value.
  const command = Buffer.from(CHECK_DACL, 'utf16le').toString('base64');
  const result = spawnSync(executable, ['-NoLogo', '-NoProfile', '-NonInteractive', '-EncodedCommand', command], {
    cwd: systemDirectory,
    env: { SystemRoot: systemRoot, WINDIR: systemRoot, PATH: systemDirectory, DOCTRINE_ACL_DIRECTORY: dir },
    stdio: 'ignore',
    windowsHide: true,
    killSignal: 'SIGKILL',
    timeout: ACL_TIMEOUT_MS,
  });
  if (result.error) return result.error.code === 'ETIMEDOUT' ? 'timeout' : 'spawn';
  return ACL_STATUS.get(result.status) ?? 'unexpected-exit';
}

/**
 * Verify the DACL of the final canonical Doctrine evidence directory on Windows.
 * Returns false for an unsafe directory or an unavailable check. Leaves ACLs untouched.
 * Tests can receive the fixed outcome code through the optional callback.
 */
export function privateWindowsDirectory(dir, report) {
  if (process.platform !== 'win32' || typeof dir !== 'string' || !LOCAL_DIRECTORY.test(dir)) {
    report?.('unsupported-path');
    return false;
  }
  const checked = tryCatch(() => checkDacl(dir));
  const status = checked.ok ? checked.value : 'check-failed';
  report?.(status);
  return status === 'private';
}
