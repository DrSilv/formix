//! Eigener FAT32-Formatierer, auch für Datenträger über 32 GB.
//!
//! Windows weigert sich, Partitionen über 32 GB mit FAT32 zu formatieren, obwohl das
//! Dateisystem bis 2 TB (bei 512-Byte-Sektoren) problemlos funktioniert und viele Geräte
//! (Autoradios, Kameras, 3D-Drucker, Konsolen) genau das verlangen.
//! Aufbau nach Microsofts "FAT32 File System Specification" (fatgen103).

use std::ffi::c_void;
use std::fs::{File, OpenOptions};
use std::io::{Seek, SeekFrom, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;

// Steuercodes aus winioctl.h
const IOCTL_DISK_GET_DRIVE_GEOMETRY: u32 = 0x0007_0000;
const IOCTL_DISK_GET_PARTITION_INFO_EX: u32 = 0x0007_0048;
const IOCTL_DISK_GET_LENGTH_INFO: u32 = 0x0007_405C;
const FSCTL_LOCK_VOLUME: u32 = 0x0009_0018;
const FSCTL_UNLOCK_VOLUME: u32 = 0x0009_001C;
const FSCTL_DISMOUNT_VOLUME: u32 = 0x0009_0020;
const FSCTL_ALLOW_EXTENDED_DASD_IO: u32 = 0x0009_0083;

const FILE_SHARE_READ: u32 = 0x1;
const FILE_SHARE_WRITE: u32 = 0x2;
const FILE_FLAG_WRITE_THROUGH: u32 = 0x8000_0000;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn DeviceIoControl(
        device: *mut c_void,
        code: u32,
        in_buf: *const c_void,
        in_size: u32,
        out_buf: *mut c_void,
        out_size: u32,
        returned: *mut u32,
        overlapped: *mut c_void,
    ) -> i32;
}

fn ioctl(file: &File, code: u32, out: &mut [u8]) -> std::io::Result<()> {
    let mut returned = 0u32;
    // SAFETY: gültiges Handle, Ausgabepuffer mit korrekter Länge, synchroner Aufruf.
    let ok = unsafe {
        DeviceIoControl(
            file.as_raw_handle() as *mut c_void,
            code,
            std::ptr::null(),
            0,
            if out.is_empty() { std::ptr::null_mut() } else { out.as_mut_ptr() as *mut c_void },
            out.len() as u32,
            &mut returned,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn u32_at(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}
fn u64_at(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(b[o..o + 8].try_into().unwrap())
}

/// Ergebnis der Layout-Berechnung (reine Mathematik, ohne Datenträgerzugriff testbar).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layout {
    pub bytes_per_sector: u32,
    pub sectors_per_cluster: u32,
    pub reserved_sectors: u32,
    pub fat_sectors: u32,
    pub total_sectors: u32,
    pub clusters: u32,
}

impl Layout {
    pub fn data_start(&self) -> u64 {
        self.reserved_sectors as u64 + 2 * self.fat_sectors as u64
    }
}

/// Clustergröße nach Microsofts Standardtabelle.
fn default_cluster_bytes(size: u64) -> u32 {
    const MB: u64 = 1024 * 1024;
    const GB: u64 = 1024 * MB;
    match size {
        s if s <= 64 * MB => 512,
        s if s <= 128 * MB => 1024,
        s if s <= 256 * MB => 2048,
        s if s <= 8 * GB => 4096,
        s if s <= 16 * GB => 8192,
        s if s <= 32 * GB => 16384,
        _ => 32768,
    }
}

pub fn compute_layout(partition_bytes: u64, bytes_per_sector: u32) -> Result<Layout, String> {
    const MIN_CLUSTERS: u64 = 65_525;
    const MAX_CLUSTERS: u64 = 0x0FFF_FFF5 - 2;

    let bps = bytes_per_sector as u64;
    let total = partition_bytes / bps;
    if total > u32::MAX as u64 {
        return Err(format!(
            "Partition zu groß für FAT32 (max. {} TB bei {}-Byte-Sektoren). Bitte exFAT wählen.",
            (u32::MAX as u64 * bps) >> 40,
            bps
        ));
    }

    let mut spc = (default_cluster_bytes(partition_bytes) as u64 / bps).max(1);
    loop {
        let reserved: u64 = 32;
        // fatgen103: FAT-Größe so wählen, dass alle Cluster hineinpassen (eher etwas zu groß).
        let fat = (4 * (total - reserved)) / (spc * bps + 8) + 1;

        // Datenbereich auf 1 MiB ausrichten (gut für SD-Karten und Flash-Speicher).
        let align = (1024 * 1024 / bps).max(1);
        let system = reserved + 2 * fat;
        let padded = system.div_ceil(align) * align;
        let reserved = if reserved + (padded - system) <= 0xFFFF {
            reserved + (padded - system)
        } else {
            reserved
        };

        let data_start = reserved + 2 * fat;
        if data_start >= total {
            return Err("Partition ist zu klein für FAT32.".into());
        }
        let clusters = (total - data_start) / spc;

        if clusters > MAX_CLUSTERS {
            if spc * bps < 65536 {
                spc *= 2;
                continue;
            }
            return Err("Partition zu groß für FAT32. Bitte exFAT wählen.".into());
        }
        if clusters < MIN_CLUSTERS {
            if spc > 1 {
                spc /= 2;
                continue;
            }
            return Err("Partition zu klein für FAT32 (unter ca. 33 MB). Bitte FAT oder exFAT wählen.".into());
        }
        return Ok(Layout {
            bytes_per_sector,
            sectors_per_cluster: spc as u32,
            reserved_sectors: reserved as u32,
            fat_sectors: fat as u32,
            total_sectors: total as u32,
            clusters: clusters as u32,
        });
    }
}

/// Bereinigt eine Volumebezeichnung nach FAT-Regeln (max. 11 Zeichen, Großbuchstaben).
pub fn fat_label(label: &str) -> [u8; 11] {
    let mut out = [b' '; 11];
    let mut i = 0;
    for c in label.chars() {
        if i == 11 {
            break;
        }
        let c = match c {
            'ä' | 'Ä' => 'A',
            'ö' | 'Ö' => 'O',
            'ü' | 'Ü' => 'U',
            'ß' => 'S',
            c => c.to_ascii_uppercase(),
        };
        if c.is_ascii_alphanumeric() || " !#$%&'()-@^_`{}~".contains(c) {
            out[i] = c as u8;
            i += 1;
        }
    }
    if i == 0 { *b"NO NAME    " } else { out }
}

pub fn boot_sector(l: &Layout, hidden: u32, spt: u16, heads: u16, serial: u32, label: &[u8; 11]) -> Vec<u8> {
    let mut b = vec![0u8; l.bytes_per_sector as usize];
    b[0..3].copy_from_slice(&[0xEB, 0x58, 0x90]);
    b[3..11].copy_from_slice(b"MSWIN4.1");
    b[11..13].copy_from_slice(&(l.bytes_per_sector as u16).to_le_bytes());
    b[13] = l.sectors_per_cluster as u8;
    b[14..16].copy_from_slice(&(l.reserved_sectors as u16).to_le_bytes());
    b[16] = 2; // Anzahl FATs
    // 17..19 RootEntCnt = 0, 19..21 TotSec16 = 0
    b[21] = 0xF8; // Medientyp: Festplatte
    // 22..24 FATSz16 = 0
    b[24..26].copy_from_slice(&spt.to_le_bytes());
    b[26..28].copy_from_slice(&heads.to_le_bytes());
    b[28..32].copy_from_slice(&hidden.to_le_bytes());
    b[32..36].copy_from_slice(&l.total_sectors.to_le_bytes());
    b[36..40].copy_from_slice(&l.fat_sectors.to_le_bytes());
    // 40..42 ExtFlags = 0 (FATs gespiegelt), 42..44 FSVer = 0
    b[44..48].copy_from_slice(&2u32.to_le_bytes()); // Stammverzeichnis-Cluster
    b[48..50].copy_from_slice(&1u16.to_le_bytes()); // FSInfo-Sektor
    b[50..52].copy_from_slice(&6u16.to_le_bytes()); // Kopie des Bootsektors
    b[64] = 0x80; // Laufwerksnummer
    b[66] = 0x29; // erweiterte Boot-Signatur
    b[67..71].copy_from_slice(&serial.to_le_bytes());
    b[71..82].copy_from_slice(label);
    b[82..90].copy_from_slice(b"FAT32   ");
    // Minimaler Bootcode: "kein Systemdatenträger" ist hier nicht nötig, nur Endlosschleife.
    b[90..92].copy_from_slice(&[0xEB, 0xFE]);
    b[510] = 0x55;
    b[511] = 0xAA;
    b
}

pub fn fsinfo_sector(l: &Layout) -> Vec<u8> {
    let mut b = vec![0u8; l.bytes_per_sector as usize];
    b[0..4].copy_from_slice(&0x4161_5252u32.to_le_bytes());
    b[484..488].copy_from_slice(&0x6141_7272u32.to_le_bytes());
    b[488..492].copy_from_slice(&(l.clusters - 1).to_le_bytes()); // freie Cluster
    b[492..496].copy_from_slice(&3u32.to_le_bytes()); // nächster freier Cluster
    b[508..512].copy_from_slice(&0xAA55_0000u32.to_le_bytes());
    b
}

fn write_at(f: &mut File, offset: u64, data: &[u8]) -> Result<(), String> {
    f.seek(SeekFrom::Start(offset))
        .and_then(|_| f.write_all(data))
        .map_err(|e| format!("Schreibfehler bei Byte {offset}: {e}"))
}

/// Formatiert das Volume (z. B. `\\?\Volume{…}\`) mit FAT32.
pub fn format(volume_path: &str, label: &str, log: &dyn Fn(String)) -> Result<(), String> {
    let path = volume_path
        .trim_end_matches('\\')
        .replacen(r"\\?\", r"\\.\", 1);

    let mut f = OpenOptions::new()
        .read(true)
        .write(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_WRITE_THROUGH)
        .open(&path)
        .map_err(|e| format!("Volume lässt sich nicht öffnen ({path}): {e}"))?;

    let _ = ioctl(&f, FSCTL_ALLOW_EXTENDED_DASD_IO, &mut []);

    let mut locked = false;
    for _ in 0..20 {
        if ioctl(&f, FSCTL_LOCK_VOLUME, &mut []).is_ok() {
            locked = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
    if !locked {
        return Err("Das Laufwerk wird gerade benutzt (Explorer-Fenster, offene Datei?). Bitte schließen und erneut versuchen.".into());
    }
    let _ = ioctl(&f, FSCTL_DISMOUNT_VOLUME, &mut []);

    // Geometrie: Cylinders(8) MediaType(4) TracksPerCylinder(4) SectorsPerTrack(4) BytesPerSector(4)
    let mut geo = [0u8; 24];
    ioctl(&f, IOCTL_DISK_GET_DRIVE_GEOMETRY, &mut geo)
        .map_err(|e| format!("Geometrie nicht lesbar: {e}"))?;
    let heads = u32_at(&geo, 12).clamp(1, 255) as u16;
    let spt = u32_at(&geo, 16).clamp(1, 63) as u16;
    let bps = u32_at(&geo, 20);
    if !(512..=4096).contains(&bps) || !bps.is_power_of_two() {
        return Err(format!("Ungewöhnliche Sektorgröße: {bps} Byte"));
    }

    let mut len = [0u8; 8];
    ioctl(&f, IOCTL_DISK_GET_LENGTH_INFO, &mut len)
        .map_err(|e| format!("Größe nicht lesbar: {e}"))?;
    let size = u64_at(&len, 0);

    // PARTITION_INFORMATION_EX: PartitionStyle(4) + Füllbytes(4) + StartingOffset(8) …
    let mut pinfo = [0u8; 144];
    let hidden = match ioctl(&f, IOCTL_DISK_GET_PARTITION_INFO_EX, &mut pinfo) {
        Ok(()) => (u64_at(&pinfo, 8) / bps as u64).min(u32::MAX as u64) as u32,
        Err(_) => 0,
    };

    let l = compute_layout(size, bps)?;
    log(format!(
        "FAT32: {} Cluster à {} KB, FAT-Größe {} MB.",
        l.clusters,
        l.sectors_per_cluster * bps / 1024,
        (l.fat_sectors as u64 * bps as u64) >> 20
    ));

    // Systembereich nullen: reservierte Sektoren, beide FATs und der Stammverzeichnis-Cluster.
    let zero_end = (l.data_start() + l.sectors_per_cluster as u64) * bps as u64;
    let chunk = vec![0u8; 1024 * 1024];
    let mut pos = 0u64;
    let mut last_pct = u64::MAX;
    while pos < zero_end {
        let n = (zero_end - pos).min(chunk.len() as u64) as usize;
        write_at(&mut f, pos, &chunk[..n])?;
        pos += n as u64;
        let pct = pos * 100 / zero_end;
        if pct / 25 != last_pct / 25 {
            log(format!("Dateisystemstrukturen schreiben … {pct} %"));
            last_pct = pct;
        }
    }

    let serial = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| (d.as_secs() as u32) ^ d.subsec_nanos().rotate_left(16))
        .unwrap_or(0x1234_5678);
    let label = fat_label(label);
    let boot = boot_sector(&l, hidden, spt, heads, serial, &label);
    let info = fsinfo_sector(&l);
    let s = bps as u64;
    write_at(&mut f, 0, &boot)?;
    write_at(&mut f, s, &info)?;
    write_at(&mut f, 6 * s, &boot)?;
    write_at(&mut f, 7 * s, &info)?;

    // Erste FAT-Einträge: Medientyp, End-of-chain, Stammverzeichnis (Cluster 2) = Ende.
    let mut fat0 = vec![0u8; bps as usize];
    fat0[0..4].copy_from_slice(&0x0FFF_FFF8u32.to_le_bytes());
    fat0[4..8].copy_from_slice(&0x0FFF_FFFFu32.to_le_bytes());
    fat0[8..12].copy_from_slice(&0x0FFF_FFFFu32.to_le_bytes());
    write_at(&mut f, l.reserved_sectors as u64 * s, &fat0)?;
    write_at(&mut f, (l.reserved_sectors as u64 + l.fat_sectors as u64) * s, &fat0)?;

    // Volumebezeichnung als Eintrag im Stammverzeichnis (so zeigt sie der Explorer an).
    if &label != b"NO NAME    " {
        let mut root = vec![0u8; bps as usize];
        root[0..11].copy_from_slice(&label);
        root[11] = 0x08; // Attribut: Volume-ID
        write_at(&mut f, l.data_start() * s, &root)?;
    }

    f.sync_all().map_err(|e| format!("Puffer leeren: {e}"))?;
    let _ = ioctl(&f, FSCTL_DISMOUNT_VOLUME, &mut []);
    let _ = ioctl(&f, FSCTL_UNLOCK_VOLUME, &mut []);
    drop(f);
    log("FAT32-Dateisystem geschrieben.".into());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const GB: u64 = 1024 * 1024 * 1024;

    fn check(l: &Layout) {
        // Die FAT muss alle Cluster (+2 reservierte Einträge) fassen.
        let needed = (l.clusters as u64 + 2) * 4;
        assert!(l.fat_sectors as u64 * l.bytes_per_sector as u64 >= needed, "{l:?}");
        // Daten liegen innerhalb der Partition.
        assert!(l.data_start() + l.clusters as u64 * l.sectors_per_cluster as u64 <= l.total_sectors as u64);
        // Ausrichtung auf 1 MiB
        assert_eq!((l.data_start() * l.bytes_per_sector as u64) % (1024 * 1024), 0, "{l:?}");
        assert!(l.clusters >= 65_525);
    }

    #[test]
    fn sd_card_64gb() {
        let l = compute_layout(64 * GB - 4 * 1024 * 1024, 512).unwrap();
        assert_eq!(l.sectors_per_cluster * 512, 32768);
        check(&l);
    }

    #[test]
    fn stick_256gb_and_1tb() {
        check(&compute_layout(256 * GB, 512).unwrap());
        check(&compute_layout(1024 * GB, 512).unwrap());
    }

    #[test]
    fn small_and_4k_sectors() {
        check(&compute_layout(4 * GB, 512).unwrap());
        check(&compute_layout(500 * GB, 4096).unwrap());
    }

    #[test]
    fn too_large() {
        assert!(compute_layout(3 * 1024 * GB, 512).is_err());
    }

    #[test]
    fn labels() {
        assert_eq!(&fat_label("Mein Stick"), b"MEIN STICK ");
        assert_eq!(&fat_label("Überlang_123456"), b"UBERLANG_12");
        assert_eq!(&fat_label(""), b"NO NAME    ");
    }
}
