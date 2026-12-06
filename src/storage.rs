//! Zugriff auf Datenträger über die Windows-Speicherverwaltung (Storage Management API).
//!
//! Die Cmdlets `Get-Disk`, `Clear-Disk`, `New-Partition`, `Format-Volume` usw. laufen auf
//! Windows on ARM nativ und brauchen keine eigenen Kernel-Treiber. Genau daran scheitern
//! viele x64-Partitionsprogramme unter Emulation. Als Rückfallebene dient `diskpart`.

use serde::Deserialize;
use std::os::windows::process::CommandExt;
use std::process::Command;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Ab dieser Größe lehnt Windows FAT32 ab, dann formatiert Formix selbst.
pub const FAT32_WINDOWS_LIMIT: u64 = 32 * 1024 * 1024 * 1024;

/// PowerShell liefert für leere Werte gern `null`.
fn null_str<'de, D: serde::Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    Ok(Option::<String>::deserialize(d)?.unwrap_or_default())
}

#[derive(Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "PascalCase", default)]
pub struct Partition {
    pub partition_number: u32,
    pub offset: u64,
    pub size: u64,
    #[serde(deserialize_with = "null_str")]
    #[serde(rename = "Type")]
    pub kind: String,
    #[serde(deserialize_with = "null_str")]
    pub drive_letter: String,
    #[serde(deserialize_with = "null_str")]
    pub volume_path: String,
    #[serde(deserialize_with = "null_str")]
    pub file_system: String,
    #[serde(deserialize_with = "null_str")]
    pub label: String,
    pub size_remaining: u64,
}

#[derive(Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "PascalCase", default)]
pub struct Disk {
    pub number: u32,
    #[serde(deserialize_with = "null_str")]
    pub name: String,
    #[serde(deserialize_with = "null_str")]
    pub bus_type: String,
    #[serde(deserialize_with = "null_str")]
    pub partition_style: String,
    pub size: u64,
    pub largest_free_extent: u64,
    pub is_boot: bool,
    pub is_system: bool,
    pub is_read_only: bool,
    pub is_offline: bool,
    pub partitions: Vec<Partition>,
}

impl Disk {
    /// Windows-Systemlaufwerk: wird nie zur Bearbeitung freigegeben.
    pub fn is_protected(&self) -> bool {
        self.is_boot || self.is_system
    }

    /// USB-Sticks, SD-Karten, externe Gehäuse.
    pub fn is_external(&self) -> bool {
        matches!(
            self.bus_type.as_str(),
            "USB" | "SD" | "MMC" | "1394" | "Virtual" | "File Backed Virtual"
        )
    }

    pub fn has_media(&self) -> bool {
        self.size > 0
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FileSystem {
    Fat32,
    ExFat,
    Ntfs,
}

impl FileSystem {
    pub const ALL: [FileSystem; 3] = [FileSystem::Fat32, FileSystem::ExFat, FileSystem::Ntfs];

    pub fn ps_name(self) -> &'static str {
        match self {
            FileSystem::Fat32 => "FAT32",
            FileSystem::ExFat => "exFAT",
            FileSystem::Ntfs => "NTFS",
        }
    }

    pub fn hint(self) -> &'static str {
        match self {
            FileSystem::Fat32 => "Läuft überall (Auto, TV, Kamera, Konsole). Dateien max. 4 GB.",
            FileSystem::ExFat => "Für große Sticks/SD-Karten. Windows, Mac, die meisten Kameras.",
            FileSystem::Ntfs => "Für externe SSDs, die nur an Windows hängen.",
        }
    }

    /// Standard-Empfehlung nach Größe (wie es auch die SD Association vorsieht).
    pub fn suggested(size: u64) -> FileSystem {
        if size <= FAT32_WINDOWS_LIMIT {
            FileSystem::Fat32
        } else {
            FileSystem::ExFat
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum PartitionStyle {
    Mbr,
    Gpt,
}

impl PartitionStyle {
    pub fn ps_name(self) -> &'static str {
        match self {
            PartitionStyle::Mbr => "MBR",
            PartitionStyle::Gpt => "GPT",
        }
    }
}

// ---------------------------------------------------------------------------------------------
// PowerShell-Ausführung
// ---------------------------------------------------------------------------------------------

/// Führt ein PowerShell-Skript unsichtbar aus. Parameter kommen als Umgebungsvariablen
/// herein, so kann ein Laufwerksname mit Anführungszeichen nichts kaputt machen.
fn run_ps(script: &str, env: &[(&str, String)]) -> Result<String, String> {
    let full = format!(
        "$ErrorActionPreference='Stop'; $ProgressPreference='SilentlyContinue'; \
         [Console]::OutputEncoding=[Text.Encoding]::UTF8; \
         try {{ {script} }} catch {{ [Console]::Error.WriteLine($_.Exception.Message); exit 1 }}"
    );
    let mut cmd = Command::new("powershell.exe");
    cmd.args([
        "-NoProfile",
        "-NonInteractive",
        "-ExecutionPolicy",
        "Bypass",
        "-EncodedCommand",
        &encode_ps(&full),
    ])
    .creation_flags(CREATE_NO_WINDOW);
    for (k, v) in env {
        cmd.env(k, v);
    }
    let out = cmd
        .output()
        .map_err(|e| format!("PowerShell konnte nicht gestartet werden: {e}"))?;
    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if out.status.success() {
        Ok(stdout)
    } else {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        Err(if stderr.is_empty() { stdout } else { stderr })
    }
}

/// `-EncodedCommand` erwartet UTF-16LE als Base64.
fn encode_ps(script: &str) -> String {
    let bytes: Vec<u8> = script.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
    base64(&bytes)
}

fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16
            | (*c.get(1).unwrap_or(&0) as u32) << 8
            | *c.get(2).unwrap_or(&0) as u32;
        s.push(T[(n >> 18) as usize & 63] as char);
        s.push(T[(n >> 12) as usize & 63] as char);
        s.push(if c.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        s.push(if c.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    s
}

// ---------------------------------------------------------------------------------------------
// Abfragen
// ---------------------------------------------------------------------------------------------

const PS_PARTITION_OBJ: &str = r#"
function Convert-Part($p) {
  $v = $null
  try { $v = $p | Get-Volume -ErrorAction Stop } catch {}
  $letter = ''
  if ($p.DriveLetter -and [int][char]$p.DriveLetter -ne 0) { $letter = [string]$p.DriveLetter }
  [pscustomobject]@{
    PartitionNumber = [uint32]$p.PartitionNumber
    Offset          = [uint64]$p.Offset
    Size            = [uint64]$p.Size
    Type            = [string]$p.Type
    DriveLetter     = $letter
    VolumePath      = [string](@($p.AccessPaths) | Where-Object { $_ -like '\\?\Volume*' } | Select-Object -First 1)
    FileSystem      = if ($v) { [string]$v.FileSystem } else { '' }
    Label           = if ($v) { [string]$v.FileSystemLabel } else { '' }
    SizeRemaining   = if ($v) { [uint64]$v.SizeRemaining } else { [uint64]0 }
  }
}
"#;

pub fn list_disks() -> Result<Vec<Disk>, String> {
    let script = format!(
        r#"{PS_PARTITION_OBJ}
Update-HostStorageCache -ErrorAction SilentlyContinue
$out = @(Get-Disk | Sort-Object Number | ForEach-Object {{
  $d = $_
  $parts = @()
  if ([string]$d.PartitionStyle -ne 'RAW') {{
    $parts = @(Get-Partition -DiskNumber $d.Number -ErrorAction SilentlyContinue | Sort-Object Offset | ForEach-Object {{ Convert-Part $_ }})
  }}
  [pscustomobject]@{{
    Number = [uint32]$d.Number; Name = [string]$d.FriendlyName; BusType = [string]$d.BusType
    PartitionStyle = [string]$d.PartitionStyle; Size = [uint64]$d.Size
    LargestFreeExtent = [uint64]$d.LargestFreeExtent
    IsBoot = [bool]$d.IsBoot; IsSystem = [bool]$d.IsSystem
    IsReadOnly = [bool]$d.IsReadOnly; IsOffline = [bool]$d.IsOffline
    Partitions = $parts
  }}
}})
ConvertTo-Json -InputObject $out -Depth 5 -Compress
"#
    );
    let json = run_ps(&script, &[])?;
    if json.is_empty() {
        return Ok(Vec::new());
    }
    serde_json::from_str(&json).map_err(|e| format!("Antwort nicht lesbar: {e}"))
}

fn get_partition(disk: u32, part: u32) -> Result<Partition, String> {
    let script = format!(
        r#"{PS_PARTITION_OBJ}
$p = Get-Partition -DiskNumber ([int]$env:FX_DISK) -PartitionNumber ([int]$env:FX_PART)
Convert-Part $p | ConvertTo-Json -Compress
"#
    );
    let json = run_ps(
        &script,
        &[("FX_DISK", disk.to_string()), ("FX_PART", part.to_string())],
    )?;
    serde_json::from_str(&json).map_err(|e| format!("Antwort nicht lesbar: {e}"))
}

// ---------------------------------------------------------------------------------------------
// Aktionen
// ---------------------------------------------------------------------------------------------

/// Sicherheitsnetz: vor jeder schreibenden Aktion erneut prüfen, ob es das Systemlaufwerk ist.
const PS_GUARD: &str = r#"
$n = [int]$env:FX_DISK
$d = Get-Disk -Number $n
if ($d.IsBoot -or $d.IsSystem) { throw 'Das ist das Windows-Systemlaufwerk. Abgebrochen.' }
"#;

/// Löscht alle Partitionen und richtet eine leere Partitionstabelle (MBR/GPT) ein.
pub fn wipe_disk(disk: u32, style: PartitionStyle, log: &dyn Fn(String)) -> Result<(), String> {
    let script = format!(
        r#"{PS_GUARD}
if ($d.IsOffline)  {{ Set-Disk -Number $n -IsOffline $false }}
if ($d.IsReadOnly) {{ Set-Disk -Number $n -IsReadOnly $false }}
$d = Get-Disk -Number $n
if ([string]$d.PartitionStyle -ne 'RAW') {{ Clear-Disk -Number $n -RemoveData -RemoveOEM -Confirm:$false }}
$d = Get-Disk -Number $n
if ([string]$d.PartitionStyle -eq 'RAW') {{
  Initialize-Disk -Number $n -PartitionStyle $env:FX_STYLE
}} elseif ([string]$d.PartitionStyle -ne $env:FX_STYLE) {{
  Set-Disk -Number $n -PartitionStyle $env:FX_STYLE
}}
"#
    );
    let env = [
        ("FX_DISK", disk.to_string()),
        ("FX_STYLE", style.ps_name().to_string()),
    ];
    log("Alle Partitionen werden gelöscht …".into());
    match run_ps(&script, &env) {
        Ok(_) => Ok(()),
        Err(e) => {
            log(format!("Windows-Speicherverwaltung meldet: {e}"));
            log("Zweiter Versuch über diskpart (Tiefenreinigung) …".into());
            diskpart_clean(disk, Some(style), log)
        }
    }
}

/// Tiefenreinigung mit diskpart: Schreibschutz-Flag entfernen, online schalten, `clean`.
pub fn diskpart_clean(
    disk: u32,
    style: Option<PartitionStyle>,
    log: &dyn Fn(String),
) -> Result<(), String> {
    // Gleiche Schutzprüfung wie bei allen anderen Aktionen.
    run_ps(PS_GUARD, &[("FX_DISK", disk.to_string())])?;

    let mut script = format!(
        "select disk {disk}\r\nattributes disk clear readonly noerr\r\nonline disk noerr\r\nclean\r\n"
    );
    if let Some(s) = style {
        script.push_str(&format!("convert {}\r\n", s.ps_name().to_lowercase()));
    }
    let path = std::env::temp_dir().join(format!("formix-diskpart-{}.txt", std::process::id()));
    std::fs::write(&path, script).map_err(|e| format!("Temporäre Datei: {e}"))?;
    let out = Command::new("diskpart.exe")
        .arg("/s")
        .arg(&path)
        .creation_flags(CREATE_NO_WINDOW)
        .output();
    let _ = std::fs::remove_file(&path);
    let out = out.map_err(|e| format!("diskpart konnte nicht gestartet werden: {e}"))?;
    // diskpart schreibt in der OEM-Codepage; für die Fehlermeldung reicht das.
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    if out.status.success() {
        log("diskpart: Datenträger bereinigt.".into());
        Ok(())
    } else {
        let tail: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
        let tail = tail[tail.len().saturating_sub(3)..].join(" ");
        Err(format!("diskpart ist fehlgeschlagen: {tail}"))
    }
}

/// Legt eine neue Partition an. `size = None` nimmt den größten freien Bereich.
pub fn create_partition(disk: u32, size: Option<u64>, fs: FileSystem) -> Result<Partition, String> {
    let script = format!(
        r#"{PS_GUARD}
$params = @{{ DiskNumber = $n }}
if ([uint64]$env:FX_SIZE -gt 0) {{ $params.Size = [uint64]$env:FX_SIZE }} else {{ $params.UseMaximumSize = $true }}
if ([string]$d.PartitionStyle -eq 'MBR') {{
  if ($env:FX_FS -eq 'FAT32') {{ $params.MbrType = 'FAT32' }} else {{ $params.MbrType = 'IFS' }}
}}
$p = New-Partition @params
[uint32]$p.PartitionNumber
"#
    );
    let env = [
        ("FX_DISK", disk.to_string()),
        ("FX_SIZE", size.unwrap_or(0).to_string()),
        ("FX_FS", fs.ps_name().to_string()),
    ];
    let out = run_ps(&script, &env)?;
    let number: u32 = out
        .lines()
        .last()
        .unwrap_or("")
        .trim()
        .parse()
        .map_err(|_| format!("Unerwartete Antwort: {out}"))?;

    // Der Volume-Pfad taucht manchmal erst nach einem Moment auf.
    for _ in 0..20 {
        let p = get_partition(disk, number)?;
        if !p.volume_path.is_empty() {
            return Ok(p);
        }
        std::thread::sleep(std::time::Duration::from_millis(300));
    }
    get_partition(disk, number)
}

/// Formatiert eine Partition. FAT32 über 32 GB erledigt Formix selbst.
pub fn format_partition(
    disk: u32,
    part: u32,
    fs: FileSystem,
    label: &str,
    log: &dyn Fn(String),
) -> Result<(), String> {
    let p = get_partition(disk, part)?;
    if fs == FileSystem::Fat32 && p.size > FAT32_WINDOWS_LIMIT {
        log("Windows erlaubt FAT32 nur bis 32 GB, Formix schreibt das Dateisystem selbst …".into());
        if p.volume_path.is_empty() {
            return Err("Kein Volume-Pfad für die Partition gefunden.".into());
        }
        crate::fat32::format(&p.volume_path, label, log)?;
        // Windows das neue Dateisystem erkennen lassen.
        let _ = run_ps(
            "Update-HostStorageCache -ErrorAction SilentlyContinue",
            &[],
        );
        return Ok(());
    }

    log(format!("Formatiere als {} …", fs.ps_name()));
    let script = format!(
        r#"{PS_GUARD}
$params = @{{ FileSystem = $env:FX_FS; Confirm = $false; Force = $true }}
if ($env:FX_LABEL) {{ $params.NewFileSystemLabel = $env:FX_LABEL }}
Get-Partition -DiskNumber $n -PartitionNumber ([int]$env:FX_PART) | Format-Volume @params | Out-Null
"#
    );
    let env = [
        ("FX_DISK", disk.to_string()),
        ("FX_PART", part.to_string()),
        ("FX_FS", fs.ps_name().to_string()),
        ("FX_LABEL", label.to_string()),
    ];
    run_ps(&script, &env).map(|_| ())
}

/// Vergibt einen Laufwerksbuchstaben, falls die Partition noch keinen hat.
pub fn ensure_drive_letter(disk: u32, part: u32) -> Result<String, String> {
    let script = r#"
$p = Get-Partition -DiskNumber ([int]$env:FX_DISK) -PartitionNumber ([int]$env:FX_PART)
if (-not $p.DriveLetter -or [int][char]$p.DriveLetter -eq 0) {
  Add-PartitionAccessPath -DiskNumber ([int]$env:FX_DISK) -PartitionNumber ([int]$env:FX_PART) -AssignDriveLetter
  $p = Get-Partition -DiskNumber ([int]$env:FX_DISK) -PartitionNumber ([int]$env:FX_PART)
}
if ($p.DriveLetter -and [int][char]$p.DriveLetter -ne 0) { [string]$p.DriveLetter } else { '' }
"#;
    run_ps(
        script,
        &[("FX_DISK", disk.to_string()), ("FX_PART", part.to_string())],
    )
}

pub fn delete_partition(disk: u32, part: u32) -> Result<(), String> {
    let script = format!(
        r#"{PS_GUARD}
Remove-Partition -DiskNumber $n -PartitionNumber ([int]$env:FX_PART) -Confirm:$false
"#
    );
    run_ps(
        &script,
        &[("FX_DISK", disk.to_string()), ("FX_PART", part.to_string())],
    )
    .map(|_| ())
}

// ---------------------------------------------------------------------------------------------
// Abläufe (laufen im Hintergrund-Thread)
// ---------------------------------------------------------------------------------------------

/// Kompletter Neuanfang: alles löschen, eine Partition über den ganzen Datenträger, formatieren.
pub fn full_reset(
    disk: u32,
    style: PartitionStyle,
    fs: FileSystem,
    label: &str,
    log: &dyn Fn(String),
) -> Result<(), String> {
    wipe_disk(disk, style, log)?;
    log(format!("Partitionstabelle {} angelegt.", style.ps_name()));
    finish_new_partition(disk, None, fs, label, log)
}

pub fn finish_new_partition(
    disk: u32,
    size: Option<u64>,
    fs: FileSystem,
    label: &str,
    log: &dyn Fn(String),
) -> Result<(), String> {
    log("Neue Partition wird angelegt …".into());
    let p = create_partition(disk, size, fs)?;
    log(format!(
        "Partition {} angelegt ({}).",
        p.partition_number,
        human_size(p.size)
    ));
    format_partition(disk, p.partition_number, fs, label, log)?;
    match ensure_drive_letter(disk, p.partition_number) {
        Ok(l) if !l.is_empty() => log(format!("Laufwerksbuchstabe {l}: vergeben.")),
        Ok(_) => log("Hinweis: Kein Laufwerksbuchstabe frei.".into()),
        Err(e) => log(format!("Hinweis: Laufwerksbuchstabe nicht vergeben ({e}).")),
    }
    Ok(())
}

pub fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = bytes as f64;
    let mut i = 0;
    while v >= 1000.0 && i < UNITS.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{bytes} B")
    } else if v >= 100.0 {
        format!("{v:.0} {}", UNITS[i])
    } else {
        format!("{v:.1} {}", UNITS[i]).replace('.', ",")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Liest die echten Datenträger (nur lesend). Start: `cargo test -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn list_real_disks() {
        let disks = list_disks().expect("list_disks");
        for d in &disks {
            println!(
                "#{} {} [{}] {} {} boot={} prot={} ext={}",
                d.number, d.name, d.bus_type, d.partition_style, human_size(d.size),
                d.is_boot, d.is_protected(), d.is_external()
            );
            for p in &d.partitions {
                println!("   {:?}", p);
            }
        }
        assert!(!disks.is_empty());
    }

    #[test]
    fn base64_matches_reference() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
    }
}
