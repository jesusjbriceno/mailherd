# Installs the test package, uses it with sample accounts and removes it.
# It trusts a throwaway certificate, so it only runs on GitHub's machines.
param([Parameter(Mandatory)] [string]$Package, [Parameter(Mandatory)] [string]$Shots)
$ErrorActionPreference = 'Stop'
if ($env:GITHUB_ACTIONS -ne 'true') { throw 'Only for the disposable machines of GitHub Actions' }

Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes, System.Drawing, System.Windows.Forms
Add-Type @'
using System; using System.Runtime.InteropServices;
public static class Win { [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h); }
'@
New-Item -ItemType Directory -Force $Shots | Out-Null
$UIA = [Windows.Automation.AutomationElement]

function Shot([string]$name) {
    $b = [Windows.Forms.Screen]::PrimaryScreen.Bounds
    $bmp = New-Object Drawing.Bitmap $b.Width, $b.Height
    [Drawing.Graphics]::FromImage($bmp).CopyFromScreen(0, 0, 0, 0, $bmp.Size)
    $bmp.Save((Join-Path $Shots "$name.png"))
}
function Window {
    $p = Get-Process MailHerd -ErrorAction SilentlyContinue | Where-Object { $_.MainWindowHandle -ne 0 } | Select-Object -First 1
    if ($p) { return $p.MainWindowHandle }
}
function Find([string]$name, $type) {
    try {
        $h = Window
        if (-not $h) { return }
        $cond = New-Object Windows.Automation.PropertyCondition($UIA::NameProperty, $name)
        if ($type) {
            $cond = New-Object Windows.Automation.AndCondition($cond,
                (New-Object Windows.Automation.PropertyCondition($UIA::ControlTypeProperty, $type)))
        }
        return $UIA::FromHandle($h).FindFirst([Windows.Automation.TreeScope]::Descendants, $cond)
    } catch { }
}
function WaitFor([string]$name, [int]$seconds, $type) {
    $end = (Get-Date).AddSeconds($seconds)
    do {
        $e = Find $name $type
        if ($e) { return $e }
        Start-Sleep -Milliseconds 300
    } while ((Get-Date) -lt $end)
    throw "Not on screen after ${seconds}s: $name"
}
# Presses a button and waits for its effect.
function Press([string]$name, [scriptblock]$done) {
    $button = WaitFor $name 30 ([Windows.Automation.ControlType]::Button)
    foreach ($try in 1..3) {
        try { $button.GetCurrentPattern([Windows.Automation.InvokePattern]::Pattern).Invoke() } catch { }
        foreach ($i in 1..20) {
            if (& $done) { return }
            Start-Sleep -Milliseconds 300
        }
        $button = Find $name ([Windows.Automation.ControlType]::Button)
        if (-not $button) { break }
    }
    if (-not (& $done)) { throw "No effect: $name" }
}
function Open-App {
    Start-Process "shell:AppsFolder\$family!MailHerd"
    $end = (Get-Date).AddSeconds(90)
    while (-not (Window)) {
        if ((Get-Date) -gt $end) { throw 'The window did not open' }
        Start-Sleep -Milliseconds 500
    }
}
function Quit-App {
    Press 'Salir por completo' { -not (Get-Process MailHerd -ErrorAction SilentlyContinue) }
}
function Test-Contains([string]$file, [string]$text) {
    # A file that cannot be read stops the check instead of passing as clean.
    $raw = [IO.File]::ReadAllBytes($file)
    return [Text.Encoding]::GetEncoding(28591).GetString($raw).Contains($text) -or
        [Text.Encoding]::Unicode.GetString($raw).Contains($text)
}

$step = 'sign and install'
try {
    $cert = New-SelfSignedCertificate -Type CodeSigningCert -Subject 'CN=MailHerd Test' -CertStoreLocation Cert:\CurrentUser\My
    $cer = Join-Path $env:RUNNER_TEMP 'mailherd-test.cer'
    Export-Certificate -Cert $cert -FilePath $cer | Out-Null
    Import-Certificate -FilePath $cer -CertStoreLocation Cert:\LocalMachine\TrustedPeople | Out-Null
    $signed = Join-Path $env:RUNNER_TEMP 'mailherd-signed.msix'
    Copy-Item $Package $signed -Force
    $signtool = Get-ChildItem "${env:ProgramFiles(x86)}\Windows Kits\10\bin\10.*\x64\signtool.exe" | Select-Object -Last 1
    & $signtool.FullName sign /fd SHA256 /sha1 $cert.Thumbprint $signed
    if ($LASTEXITCODE -ne 0) { throw 'signtool failed' }
    Add-AppxPackage -Path $signed
    $app = Get-AppxPackage -Name UniversoInvisible.MailHerd.Test
    $family = $app.PackageFamilyName
    Write-Output "installed $($app.Version)"

    $step = 'sample accounts'
    Open-App
    Press 'Probar con cuentas de ejemplo' { -not (Find 'Probar con cuentas de ejemplo') }
    [void](WaitFor 'Completo' 90)
    Shot 'samples'
    $data = Join-Path $env:LOCALAPPDATA "Packages\$family\LocalCache\Local\dev.universoinvisible.mailherd"
    if (-not (Test-Path $data)) { throw 'the data is not in the private folder of the package' }

    $step = 'imap form'
    # The protected folder is only counted, never read.
    $vault = Join-Path $data 'credentials'
    $before = @(Get-ChildItem $vault -Force).Count
    $edit = [Windows.Automation.ControlType]::Edit
    Press 'Añadir otra cuenta (IMAP)' { Find 'Servidor IMAP' $edit }
    $invented = 'clave-inventada-77'
    $keys = New-Object -ComObject WScript.Shell
    foreach ($f in @(@('Dirección de correo', 'prueba@example.org'), @('Servidor IMAP', 'imap.example.org'),
            @('Contraseña de aplicación', $invented))) {
        [void][Win]::SetForegroundWindow((Window))
        (WaitFor $f[0] 10 $edit).SetFocus()
        Start-Sleep -Milliseconds 300
        $keys.SendKeys($f[1])
        Start-Sleep -Milliseconds 300
    }
    $value = [Windows.Automation.ValuePattern]::Pattern
    if ((Find 'Servidor IMAP' $edit).GetCurrentPattern($value).Current.Value -ne 'imap.example.org') {
        throw 'the form did not take the keys'
    }
    Shot 'imap-form'
    $unreachable = 'No se ha podido conectar con el servidor. Revisa el nombre y la conexión a internet.'
    # One press only: the answer depends on the network and may take a while.
    (Find 'Conectar' ([Windows.Automation.ControlType]::Button)).GetCurrentPattern([Windows.Automation.InvokePattern]::Pattern).Invoke()
    [void](WaitFor $unreachable 90)
    Shot 'imap-error'
    if ((Find 'Contraseña de aplicación' $edit).GetCurrentPattern($value).Current.Value) {
        throw 'the password is still in the form'
    }
    if (@(Get-ChildItem $vault -Force).Count -ne $before) { throw 'a credential was saved after the error' }
    Press 'Cancelar' { -not (Find 'Servidor IMAP' $edit) }
    Write-Output 'imap form: explained the error and saved no credential'

    $step = 'close and reopen'
    Quit-App
    Start-Sleep -Seconds 5
    # With the app closed every file can be read.
    $files = @(Get-ChildItem $data -Recurse -File -Force | Where-Object { -not $_.FullName.StartsWith($vault) })
    if ($files.Count -eq 0) { throw 'no files to scan' }
    foreach ($file in $files) {
        if (Test-Contains $file.FullName $invented) { throw "password found in $($file.Name)" }
    }
    Write-Output "scanned $($files.Count) files: no password"
    Open-App
    [void](WaitFor 'Completo' 60)
    if (Find 'Probar con cuentas de ejemplo') { throw 'the inventories were lost' }
    Quit-App

    $step = 'remove'
    Remove-AppxPackage -Package $app.PackageFullName
    Start-Sleep -Seconds 3
    if (Get-AppxPackage -Name UniversoInvisible.MailHerd.Test) { throw 'still installed' }
    # PRIVACY.md promises this.
    if (Test-Path $data) { throw 'the data is still there after removing the package' }
    Write-Output 'removed with its data'
    Write-Output 'PASS'
} catch {
    $reason = "FAILED at ${step}: $_"
    try { Shot 'failure' } catch { }
    try {
        $all = $UIA::FromHandle((Window)).FindAll([Windows.Automation.TreeScope]::Descendants, [Windows.Automation.Condition]::TrueCondition)
        foreach ($e in $all) { Write-Output "  ui: $($e.Current.ControlType.ProgrammaticName) | $($e.Current.Name)" }
    } catch { }
    throw $reason
}
