// This fixed PowerShell program binds the documented Win32 APIs in-process.
// It does not invoke Add-Type or a compiler. The only process it spawns is the
// shell, created atomically in its private, kill-on-close job.
export const WINDOWS_JOB_COMMAND = String.raw`
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

function New-NativeType {
    $assembly = [AppDomain]::CurrentDomain.DefineDynamicAssembly(
        [Reflection.AssemblyName]::new('PursueJob'), [Reflection.Emit.AssemblyBuilderAccess]::Run)
    $module = $assembly.DefineDynamicModule('PursueJob')
    return $module.DefineType('PursueNative', [Reflection.TypeAttributes]'Public, Abstract, Sealed')
}

function Add-NativeMethod($builder, [string]$library, [string]$name, [type]$returnType, [type[]]$parameters) {
    $method = $builder.DefineMethod($name, [Reflection.MethodAttributes]'Public, Static, PinvokeImpl',
        $returnType, $parameters)
    $attribute = [Runtime.InteropServices.DllImportAttribute]
    $constructor = $attribute.GetConstructor([type[]]@([string]))
    $fields = [Reflection.FieldInfo[]]@($attribute.GetField('CharSet'), $attribute.GetField('SetLastError'),
        $attribute.GetField('ExactSpelling'), $attribute.GetField('CallingConvention'))
    $callingConvention = [Runtime.InteropServices.CallingConvention]::Winapi
    if ($library -eq 'msvcrt.dll') { $callingConvention = [Runtime.InteropServices.CallingConvention]::Cdecl }
    $values = [object[]]@([Runtime.InteropServices.CharSet]::Unicode, $true, $true, $callingConvention)
    $method.SetCustomAttribute([Reflection.Emit.CustomAttributeBuilder]::new(
        $constructor, [object[]]@($library), $fields, $values))
    $method.SetImplementationFlags([Reflection.MethodImplAttributes]::PreserveSig)
    if ($returnType -ne [bool] -or $name -eq 'CloseHandle') { return }

    # Capture last-error on the same thread, before the PowerShell binder can
    # make another native call. The checked entry point returns zero on success.
    $checked = $builder.DefineMethod($name + 'Error', [Reflection.MethodAttributes]'Public, Static',
        [int], $parameters)
    $il = $checked.GetILGenerator()
    $failed = $il.DefineLabel()
    $hasErrorCode = $il.DefineLabel()
    $opcodes = [Reflection.Emit.OpCodes]
    for ($index = 0; $index -lt $parameters.Length; $index++) {
        $il.Emit($opcodes::Ldarg, [int16]$index)
    }
    $il.Emit($opcodes::Call, $method)
    $il.Emit($opcodes::Brfalse_S, $failed)
    $il.Emit($opcodes::Ldc_I4_0)
    $il.Emit($opcodes::Ret)
    $il.MarkLabel($failed)
    $il.Emit($opcodes::Call, [Runtime.InteropServices.Marshal].GetMethod('GetLastWin32Error'))
    $il.Emit($opcodes::Dup)
    $il.Emit($opcodes::Brtrue_S, $hasErrorCode)
    $il.Emit($opcodes::Pop)
    $il.Emit($opcodes::Ldc_I4_M1)
    $il.MarkLabel($hasErrorCode)
    $il.Emit($opcodes::Ret)
}

function New-JobApi {
    $builder = New-NativeType
    $kernel = 'kernel32.dll'
    $pointerReference = [IntPtr].MakeByRefType()
    $uintReference = [uint32].MakeByRefType()
    Add-NativeMethod $builder $kernel 'CreateJobObjectW' ([IntPtr]) @([IntPtr], [IntPtr])
    Add-NativeMethod $builder $kernel 'SetInformationJobObject' ([bool]) @([IntPtr], [int], [IntPtr], [uint32])
    Add-NativeMethod $builder $kernel 'QueryInformationJobObject' ([bool]) @([IntPtr], [int], [IntPtr], [uint32], [IntPtr])
    Add-NativeMethod $builder $kernel 'TerminateJobObject' ([bool]) @([IntPtr], [uint32])
    Add-NativeMethod $builder $kernel 'GetExitCodeProcess' ([bool]) @([IntPtr], $uintReference)
    Add-NativeMethod $builder $kernel 'GetStdHandle' ([IntPtr]) @([int])
    Add-NativeMethod $builder $kernel 'GetCurrentProcess' ([IntPtr]) @()
    Add-NativeMethod $builder $kernel 'DuplicateHandle' ([bool]) @(
        [IntPtr], [IntPtr], [IntPtr], $pointerReference, [uint32], [bool], [uint32])
    Add-NativeMethod $builder $kernel 'CreateFileW' ([IntPtr]) @(
        [string], [uint32], [uint32], [IntPtr], [uint32], [uint32], [IntPtr])
    Add-NativeMethod $builder $kernel 'InitializeProcThreadAttributeList' ([bool]) @(
        [IntPtr], [int], [int], $pointerReference)
    Add-NativeMethod $builder $kernel 'UpdateProcThreadAttribute' ([bool]) @(
        [IntPtr], [int], [IntPtr], [IntPtr], [IntPtr], [IntPtr], [IntPtr])
    Add-NativeMethod $builder $kernel 'DeleteProcThreadAttributeList' ([void]) @([IntPtr])
    Add-NativeMethod $builder $kernel 'CreateProcessW' ([bool]) @(
        [IntPtr], [IntPtr], [IntPtr], [IntPtr], [bool], [uint32], [IntPtr], [IntPtr], [IntPtr], [IntPtr])
    Add-NativeMethod $builder $kernel 'CloseHandle' ([bool]) @([IntPtr])
    Add-NativeMethod $builder 'msvcrt.dll' '_get_osfhandle' ([IntPtr]) @([int])
    return $builder.CreateType()
}

function Assert-Native([bool]$ok, [string]$operation) {
    if (!$ok) {
        throw [ComponentModel.Win32Exception]::new(-1, "$operation (Windows error unavailable)")
    }
}

function Assert-WindowsError([int]$code, [string]$operation) {
    if ($code -ne 0) {
        throw [ComponentModel.Win32Exception]::new($code, "$operation (Windows error $code)")
    }
}
function New-Buffer([int]$size, $buffers) {
    $buffer = [Runtime.InteropServices.Marshal]::AllocHGlobal($size)
    $buffers.Add($buffer)
    [Runtime.InteropServices.Marshal]::Copy([byte[]]::new($size), 0, $buffer, $size)
    return $buffer
}

function Copy-StandardHandle([int]$number, $handles) {
    $current = $native::GetCurrentProcess()
    $copy = [IntPtr]::Zero
    Assert-WindowsError ($native::DuplicateHandleError($current, $native::GetStdHandle($number), $current,
        [ref]$copy, 0, $true, 2)) 'duplicate shell output handle'
    $handles.Add($copy)
    return $copy
}

function New-NullInput($buffers, $handles) {
    $attributes = New-Buffer $layout.securitySize $buffers
    [Runtime.InteropServices.Marshal]::WriteInt32($attributes, $layout.securitySize)
    [Runtime.InteropServices.Marshal]::WriteInt32($attributes, $layout.inheritOffset, 1)
    $inputHandle = $native::CreateFileW('NUL', [uint32]2147483648, 3, $attributes, 3, 0, [IntPtr]::Zero)
    Assert-Native ($inputHandle -ne [IntPtr](-1)) 'open shell input'
    $handles.Add($inputHandle)
    return $inputHandle
}

function Set-ProcessAttribute([IntPtr]$list, [int]$key, [IntPtr[]]$values, $buffers) {
    $size = $values.Count * [IntPtr]::Size
    $argument = New-Buffer $size $buffers
    [Runtime.InteropServices.Marshal]::Copy($values, 0, $argument, $values.Count)
    Assert-WindowsError ($native::UpdateProcThreadAttributeError($list, 0, [IntPtr]$key, $argument,
        [IntPtr]$size, [IntPtr]::Zero, [IntPtr]::Zero)) 'set shell process attribute'
}

function Start-OwnedShell([IntPtr]$job, [string]$command, [string]$environment, $handles, $launchState) {
    $buffers = [Collections.Generic.List[IntPtr]]::new()
    $attributes = [IntPtr]::Zero
    try {
        $length = [IntPtr]::Zero
        $null = $native::InitializeProcThreadAttributeList([IntPtr]::Zero, 2, 0, [ref]$length)
        Assert-Native ($length -ne [IntPtr]::Zero) 'size shell process attributes'
        $list = New-Buffer $length.ToInt32() $buffers
        Assert-WindowsError ($native::InitializeProcThreadAttributeListError($list, 2, 0, [ref]$length)) 'initialize shell process attributes'
        $attributes = $list

        $inputHandle = New-NullInput $buffers $handles
        $outputHandle = Copy-StandardHandle -11 $handles
        $errorHandle = Copy-StandardHandle -12 $handles
        # PROC_THREAD_ATTRIBUTE_HANDLE_LIST and PROC_THREAD_ATTRIBUTE_JOB_LIST.
        Set-ProcessAttribute $attributes 0x20002 @($inputHandle, $outputHandle, $errorHandle) $buffers
        Set-ProcessAttribute $attributes 0x2000D @($job) $buffers

        $startup = New-Buffer $layout.startupSize $buffers
        [Runtime.InteropServices.Marshal]::WriteInt32($startup, $layout.startupSize)
        [Runtime.InteropServices.Marshal]::WriteInt32($startup, $layout.flagsOffset, 0x100)
        [Runtime.InteropServices.Marshal]::WriteIntPtr($startup, $layout.inputOffset, $inputHandle)
        [Runtime.InteropServices.Marshal]::WriteIntPtr($startup, $layout.outputOffset, $outputHandle)
        [Runtime.InteropServices.Marshal]::WriteIntPtr($startup, $layout.errorOffset, $errorHandle)
        [Runtime.InteropServices.Marshal]::WriteIntPtr($startup, $layout.attributesOffset, $attributes)

        $line = [Text.Encoding]::Unicode.GetString([Convert]::FromBase64String($command))
        $linePtr = [Runtime.InteropServices.Marshal]::StringToHGlobalUni($line)
        $buffers.Add($linePtr)
        $envBytes = [Convert]::FromBase64String($environment)
        $envPtr = New-Buffer $envBytes.Length $buffers
        [Runtime.InteropServices.Marshal]::Copy($envBytes, 0, $envPtr, $envBytes.Length)
        $processInfo = New-Buffer $layout.processInfoSize $buffers
        # CREATE_NO_WINDOW | EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT.
        Assert-WindowsError ($native::CreateProcessWError([IntPtr]::Zero, $linePtr, [IntPtr]::Zero, [IntPtr]::Zero, $true,
            0x08080400, $envPtr, [IntPtr]::Zero, $startup, $processInfo)) 'start shell in job'
        $launchState.started = $true
        $processHandle = [Runtime.InteropServices.Marshal]::ReadIntPtr($processInfo)
        $handles.Add($processHandle)
        $handles.Add([Runtime.InteropServices.Marshal]::ReadIntPtr($processInfo, [IntPtr]::Size))
        return $processHandle
    } finally {
        if ($attributes -ne [IntPtr]::Zero) { $native::DeleteProcThreadAttributeList($attributes) }
        foreach ($buffer in $buffers) { [Runtime.InteropServices.Marshal]::FreeHGlobal($buffer) }
    }
}

function Send-Status([string]$message) {
    $status.WriteLine($message)
    $status.Flush()
}

function Wait-OwnedShell([IntPtr]$job, [IntPtr]$processHandle, $cancellation, $buffers) {
    # JOBOBJECT_BASIC_ACCOUNTING_INFORMATION has a fixed 48-byte layout.
    $accounting = New-Buffer 48 $buffers
    $stopping = $false
    while ($true) {
        if (!$stopping -and $cancellation.IsCompleted) {
            Assert-WindowsError ($native::TerminateJobObjectError($job, 1)) 'terminate shell job'
            $stopping = $true
        }
        Assert-WindowsError ($native::QueryInformationJobObjectError($job, 1, $accounting, 48, [IntPtr]::Zero)) 'observe shell job'
        if ([Runtime.InteropServices.Marshal]::ReadInt32($accounting, 40) -eq 0) {
            $code = [uint32]0
            Assert-WindowsError ($native::GetExitCodeProcessError($processHandle, [ref]$code)) 'read shell exit'
            if ($stopping) { Send-Status 'stopped' }
            else { Send-Status ('exit ' + $code.ToString([Globalization.CultureInfo]::InvariantCulture)) }
            return
        }
        [Threading.Thread]::Sleep(15)
    }
}

# Win32 structure sizes and field offsets for the current process ABI.
if ([IntPtr]::Size -eq 8) {
    $layout = @{ limitsSize = 144; securitySize = 24; inheritOffset = 16; startupSize = 112; flagsOffset = 60;
        inputOffset = 80; outputOffset = 88; errorOffset = 96; attributesOffset = 104; processInfoSize = 24 }
} else {
    $layout = @{ limitsSize = 112; securitySize = 12; inheritOffset = 8; startupSize = 72; flagsOffset = 44;
        inputOffset = 56; outputOffset = 60; errorOffset = 64; attributesOffset = 68; processInfoSize = 16 }
}

$native = New-JobApi
$control = [Microsoft.Win32.SafeHandles.SafeFileHandle]::new($native::_get_osfhandle(3), $false)
$statusStream = [IO.FileStream]::new($control, [IO.FileAccess]::Write)
$status = [IO.StreamWriter]::new($statusStream, [Text.UTF8Encoding]::new($false), 128, $false)
$reader = [IO.StreamReader]::new([Console]::OpenStandardInput(), [Text.Encoding]::ASCII)
$buffers = [Collections.Generic.List[IntPtr]]::new()
$handles = [Collections.Generic.List[IntPtr]]::new()
$launchState = @{ started = $false }
$job = [IntPtr]::Zero
try {
    $job = $native::CreateJobObjectW([IntPtr]::Zero, [IntPtr]::Zero)
    Assert-Native ($job -ne [IntPtr]::Zero) 'create shell job'
    $limits = New-Buffer $layout.limitsSize $buffers
    # JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE. No breakaway flags are enabled.
    [Runtime.InteropServices.Marshal]::WriteInt32($limits, 16, 0x2000)
    Assert-WindowsError ($native::SetInformationJobObjectError($job, 9, $limits, $layout.limitsSize)) 'configure shell job'
    Send-Status 'ready'

    $command = $reader.ReadLine()
    $environment = $reader.ReadLine()
    if ($null -eq $command -or $null -eq $environment) { exit 0 }
    $cancellation = $reader.ReadLineAsync()
    if ($cancellation.IsCompleted) {
        Send-Status 'stopped'
        exit 0
    }
    $shell = Start-OwnedShell $job $command $environment $handles $launchState
    Wait-OwnedShell $job $shell $cancellation $buffers
    exit 0
} catch {
    $exception = $_.Exception.GetBaseException()
    $message = 'Windows job supervisor could not complete a managed operation'
    if ($exception -is [ComponentModel.Win32Exception]) { $message = $exception.Message }
    if ($launchState.started) { Send-Status ('unknown ' + $message) }
    else { Send-Status ('error ' + $message) }
    exit 1
} finally {
    if ($job -ne [IntPtr]::Zero) { $null = $native::CloseHandle($job) }
    foreach ($handle in $handles) { $null = $native::CloseHandle($handle) }
    foreach ($buffer in $buffers) { [Runtime.InteropServices.Marshal]::FreeHGlobal($buffer) }
    $status.Dispose()
}
`;
