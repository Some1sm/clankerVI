//! Replacement DXIL shaders (`VICTORY_SHADER_REPLACE`) validated against the
//! translated [`HostShader`] binding interface (`PSV0`, no `RTS0`).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{OnceLock, Mutex};

use victory_shader::emit::{HostShader, ROOT_CBV_SPACE, SAMPLER_SPACE, USER_DATA_SPACE};
use victory_shader::{Container, DxilProgram, FourCC, ShaderKind};

const STAGES: [(&str, ShaderKind); 4] = [
    ("vertex", ShaderKind::Vertex),
    ("pixel", ShaderKind::Pixel),
    ("compute", ShaderKind::Compute),
    ("mesh", ShaderKind::Mesh),
];

/// `PSVResourceKind` value for a structured SRV (`t` binding that is not raw/typed).
const KIND_STRUCTURE: u32 = 4;

/// A resource slot bound by a replacement DXIL container (`PSV0`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Binding {
    pub kind: u32,
    pub space: u32,
    pub lower: u32,
    pub upper: u32,
    pub structure: bool,
}

impl std::fmt::Display for Binding {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (class, what) = match self.kind {
            1 => ('s', "sampler"),
            2 => ('b', "CBV"),
            3 => ('t', "typed SRV"),
            4 if self.structure => ('t', "structured SRV"),
            4 | 5 => ('t', "raw SRV"),
            6 => ('u', "typed UAV"),
            7 => ('u', "raw UAV"),
            8 => ('u', "structured UAV"),
            9 => ('u', "structured UAV with a counter"),
            _ => ('?', "resource of unknown type"),
        };
        write!(f, "{what} {class}{}", self.lower)?;
        if self.upper != self.lower {
            write!(f, "..{}", self.upper)?;
        }
        write!(f, " space{}", self.space)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct ReplacementHash(u64);

impl ReplacementHash {
    fn parse(hash: &str) -> Option<Self> {
        if hash.len() != 16 || !hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
            return None;
        }
        u64::from_str_radix(hash, 16).ok().map(Self)
    }
}

/// A validated DXIL replacement file on disk.
pub struct ReplacementFile {
    pub path: PathBuf,
    pub bytes: Vec<u8>,
    pub digest_set: bool,
    pub bindings: Vec<Binding>,
}

static FOLDER: OnceLock<Result<HashMap<(ReplacementHash, &'static str), ReplacementFile>, String>> =
    OnceLock::new();

static REPLACED: AtomicU64 = AtomicU64::new(0);
static REFUSED: AtomicU64 = AtomicU64::new(0);
static SEEN_KEYS: OnceLock<Mutex<std::collections::HashSet<(ReplacementHash, &'static str)>>> =
    OnceLock::new();

fn off_value(value: &str) -> bool {
    let value = value.trim();
    ["0", "off", "none"]
        .iter()
        .any(|off| value.eq_ignore_ascii_case(off))
}

fn switched_off() -> bool {
    std::env::var("VICTORY_SHADER_REPLACE").is_ok_and(|v| off_value(&v))
}

fn named_folder(value: &std::ffi::OsStr) -> Option<PathBuf> {
    match value.to_str() {
        Some(text) => Some(text.trim())
            .filter(|t| !t.is_empty())
            .map(PathBuf::from),
        None => Some(PathBuf::from(value)),
    }
}

fn candidates(at: &Path) -> Vec<PathBuf> {
    [Some(at), at.parent(), at.parent().and_then(Path::parent)]
        .into_iter()
        .flatten()
        .map(|d| d.join("shader-replace"))
        .collect()
}

fn folder_optional() -> Result<Option<PathBuf>, String> {
    if let Some(dir) = std::env::var_os("VICTORY_SHADER_REPLACE")
        .as_deref()
        .and_then(named_folder)
    {
        if !dir.is_dir() {
            return Err(format!(
                "VICTORY_SHADER_REPLACE folder does not exist: {}",
                dir.display()
            ));
        }
        return Ok(Some(dir));
    }
    let Ok(exe) = std::env::current_exe() else {
        return Ok(None);
    };
    let at = exe.parent().unwrap_or(Path::new("."));
    Ok(candidates(at).into_iter().find(|d| d.is_dir()))
}

fn key(name: &str, suffix: &str) -> Option<(String, &'static str, ShaderKind)> {
    let stem = name.strip_suffix(suffix)?;
    let (hash, stage) = stem.split_once('.')?;
    ReplacementHash::parse(hash)?;
    let &(stage, kind) = STAGES.iter().find(|&&(s, _)| s == stage)?;
    Some((hash.to_owned(), stage, kind))
}

/// Parses `PSV0` resource bindings out of a DXBC container.
pub fn parse_psv0_bindings(c: &Container<'_>) -> Result<Vec<Binding>, String> {
    let psv = c
        .part(FourCC::PSV0)
        .ok_or("no PSV0 part: its bindings cannot be checked")?
        .data;
    let word = |at: usize| {
        psv.get(at..at + 4)
            .map(|b| u32::from_le_bytes(b.try_into().expect("4 bytes")))
            .ok_or_else(|| "a PSV0 part cut short".to_owned())
    };
    let info = word(0)? as usize;
    let count = word(4 + info)? as usize;
    if count == 0 {
        return Ok(Vec::new());
    }
    let stride = word(8 + info)? as usize;
    if stride < 16 {
        return Err(format!("PSV0 resource records of {stride} bytes"));
    }
    (0..count)
        .map(|i| {
            let at = 12 + info + i * stride;
            Ok(Binding {
                kind: word(at)?,
                space: word(at + 4)?,
                lower: word(at + 8)?,
                upper: word(at + 12)?,
                structure: stride >= 24 && word(at + 16)? == KIND_STRUCTURE,
            })
        })
        .collect()
}

/// Validates and loads one `.dxil` replacement container, fixing its D3D12 digest
/// if compiled unsigned (e.g. via `dxc -Qstrip_reflect -Qstrip_debug`).
pub fn load_validated_dxil(
    path: &Path,
) -> Result<((String, &'static str), ReplacementFile), String> {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    let Some((hash, stage, kind)) = key(name, ".dxil") else {
        return Err(
            "not named <16 lower-case hex digits>.<vertex|pixel|compute|mesh>.dxil".to_owned(),
        );
    };
    let mut bytes = std::fs::read(path).map_err(|e| format!("unreadable: {e}"))?;
    let c = Container::parse(&bytes).map_err(|e| format!("container parse error ({e})"))?;
    let part = c.part(FourCC::DXIL).ok_or("missing DXIL part")?;
    let program =
        DxilProgram::parse(part.data).map_err(|e| format!("invalid DXIL part: {e}"))?;
    if program.kind != kind {
        return Err(format!("a {:?} program, named {stage}", program.kind));
    }
    if c.part(FourCC::RTS0).is_some() {
        return Err("contains RTS0 root signature; host supplies it from translation".to_owned());
    }
    let bindings = parse_psv0_bindings(&c)?;
    let digest = victory_shader::emit::container_digest(&bytes);
    let digest_set = bytes[4..20] != digest;
    if digest_set {
        bytes[4..20].copy_from_slice(&digest);
    }
    Ok((
        (hash, stage),
        ReplacementFile {
            path: path.to_owned(),
            bytes,
            digest_set,
            bindings,
        },
    ))
}

fn read(dir: &Path) -> Result<HashMap<(ReplacementHash, &'static str), ReplacementFile>, String> {
    let mut files = HashMap::new();
    let mut refused = 0u64;
    let entries = std::fs::read_dir(dir).map_err(|e| {
        format!(
            "the replacement shaders' folder {} cannot be read: {e}",
            dir.display()
        )
    })?;
    let mut paths: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file() && p.extension().is_some_and(|e| e == "dxil"))
        .collect();
    paths.sort();
    for path in paths {
        match load_validated_dxil(&path) {
            Ok(((hash, stage), file)) => {
                if let Some(key_hash) = ReplacementHash::parse(&hash) {
                    files.insert((key_hash, stage), file);
                }
            }
            Err(why) => {
                refused += 1;
                tracing::warn!(
                    file = %path.display(),
                    "shader replacement refused: {why}; the translation is used"
                );
            }
        }
    }
    REFUSED.fetch_add(refused, Relaxed);
    tracing::info!(
        folder = %dir.display(),
        usable = files.len(),
        refused,
        "shader replacements: folder read"
    );
    Ok(files)
}

/// Initializes the replacement directory (once). Returns an error only if
/// `VICTORY_SHADER_REPLACE` explicitly names a missing or unreadable directory.
pub fn open() -> Result<(), String> {
    FOLDER
        .get_or_init(|| {
            if switched_off() {
                tracing::info!(
                    "shader replacements: off (VICTORY_SHADER_REPLACE=0), using translated shaders"
                );
                return Ok(HashMap::new());
            }
            match folder_optional()? {
                Some(dir) => read(&dir),
                None => Ok(HashMap::new()),
            }
        })
        .as_ref()
        .map(|_| ())
        .map_err(Clone::clone)
}

fn files() -> &'static HashMap<(ReplacementHash, &'static str), ReplacementFile> {
    if FOLDER.get().is_none()
        && let Err(e) = open()
    {
        tracing::warn!(error = %e, "shader replacement folder unavailable; using translated shaders");
        let _ = FOLDER.set(Ok(HashMap::new()));
    }
    FOLDER
        .get()
        .and_then(|f| f.as_ref().ok())
        .expect("shader_replace initialized")
}

fn declared(host: &HostShader, b: &Binding, register: u32) -> bool {
    let root = |slots: &[u8]| {
        b.space == ROOT_CBV_SPACE && u8::try_from(register).is_ok_and(|r| slots.contains(&r))
    };
    match b.kind {
        // CBV: root constants `b0 space0` or root CBV `b<slot> space1`.
        2 => {
            (b.space == USER_DATA_SPACE && register == 0 && host.user_data_dwords() > 0)
                || root(&host.root_cbvs)
        }
        // SRV: non-structure raw SRVs `t<slot> space1`.
        4 => !b.structure && root(&host.root_srvs),
        // UAV: raw UAVs `u<slot> space1`.
        7 => root(&host.root_uavs),
        // Static sampler: `s<n> space0`.
        1 => b.space == SAMPLER_SPACE && (register as usize) < host.static_samplers.len(),
        _ => false,
    }
}

/// Applies a validated `.dxil` replacement for `(hash, stage)` if present and
/// binding-compatible with `host`. Returns the loaded file path when replaced.
pub fn apply(hash: &str, stage: &str, host: &mut HostShader) -> Option<&'static Path> {
    let stage = STAGES.iter().find(|s| s.0 == stage)?.0;
    let key_hash = ReplacementHash::parse(hash)?;
    let file = files().get(&(key_hash, stage))?;
    let undeclared = file.bindings.iter().find_map(|b| {
        let unbounded = b.upper < b.lower || b.upper - b.lower >= 256;
        (unbounded || (b.lower..=b.upper).any(|r| !declared(host, b, r))).then_some(b)
    });
    if let Some(b) = undeclared {
        REFUSED.fetch_add(1, Relaxed);
        tracing::warn!(
            hash,
            stage,
            file = %file.path.display(),
            "shader replacement refused: binds {b}, which the translation does not declare"
        );
        return None;
    }
    host.dxil = file.bytes.clone();
    host.half_views.clear();
    let first_seen = SEEN_KEYS
        .get_or_init(|| Mutex::new(Default::default()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert((key_hash, stage));
    if first_seen {
        REPLACED.fetch_add(1, Relaxed);
        tracing::info!(
            hash,
            stage,
            file = %file.path.display(),
            size = file.bytes.len(),
            blake3 = %&blake3::hash(&file.bytes).to_hex()[..16],
            digest = if file.digest_set { "set" } else { "kept" },
            "shader replaced"
        );
    }
    Some(file.path.as_path())
}

/// Returns `(replaced, refused)` counts since process start.
pub fn counts() -> [u64; 2] {
    [REPLACED.load(Relaxed), REFUSED.load(Relaxed)]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;

    #[test]
    fn candidates_match_exe_and_build_tree_layouts() {
        let repo = Path::new("repo");
        let target = repo.join("target");
        let plain = target.join("release");
        assert_eq!(
            candidates(&plain),
            vec![
                plain.join("shader-replace"),
                target.join("shader-replace"),
                repo.join("shader-replace"),
            ]
        );
        let explicit = target.join("x86_64-pc-windows-msvc").join("release");
        assert_eq!(candidates(&explicit)[2], target.join("shader-replace"));
    }

    #[test]
    fn replacement_hash_and_key_validate_strictly() {
        let hash = ReplacementHash::parse("191ecaed66eea3b1").unwrap();
        assert_eq!(hash.0, 0x191ecaed66eea3b1);
        assert!(ReplacementHash::parse("191ECAED66EEA3B1").is_none());
        assert!(ReplacementHash::parse("191ecaed66eea3").is_none());
        assert!(ReplacementHash::parse("191ecaed66eea3bZ").is_none());

        let (parsed, stage, kind) = key("191ecaed66eea3b1.compute.dxil", ".dxil").unwrap();
        assert_eq!(parsed, "191ecaed66eea3b1");
        assert_eq!(stage, "compute");
        assert_eq!(kind, ShaderKind::Compute);
        assert!(key("191ECAED66EEA3B1.compute.dxil", ".dxil").is_none());
        assert!(key("191ecaed66eea3b1.domain.dxil", ".dxil").is_none());
    }

    #[test]
    fn off_values_and_named_folders_parse_cleanly() {
        for v in ["0", "off", "none", "OFF", "Off", " None ", "0 "] {
            assert!(off_value(v), "{v:?} should disable shader_replace");
        }
        for v in ["1", r"D:\victory\shader-replace", "offline"] {
            assert!(!off_value(v), "{v:?} should not disable shader_replace");
        }
        assert_eq!(
            named_folder(OsStr::new(r"D:\victory\shader-replace ")),
            Some(PathBuf::from(r"D:\victory\shader-replace"))
        );
        assert_eq!(named_folder(OsStr::new("  ")), None);
    }

    #[test]
    fn declared_enforces_exact_host_bindings() {
        let host = HostShader {
            stage: victory_shader::HwStage::Cs,
            dxil: Vec::new(),
            user_data: vec![victory_shader::emit::UserData {
                index: 2,
                slot: 0,
                root: victory_shader::RootType::Constants,
                dword: 0,
            }],
            samplers: vec![[0; 4]],
            static_samplers: vec![victory_shader::emit::StaticSampler {
                filter: 0,
                address: [0; 3],
                mip_lod_bias: 0.0,
                max_anisotropy: 1,
                comparison: 0,
                border: 0,
                min_lod: 0.0,
                max_lod: 0.0,
            }],
            root_cbvs: vec![2],
            root_srvs: vec![1, 255],
            root_uavs: vec![4],
            root_indexed_views: Vec::new(),
            half_views: Vec::new(),
        };
        assert!(declared(&host, &Binding { kind: 2, space: USER_DATA_SPACE, lower: 0, upper: 0, structure: false }, 0));
        assert!(!declared(&host, &Binding { kind: 2, space: USER_DATA_SPACE, lower: 1, upper: 1, structure: false }, 1));
        assert!(declared(&host, &Binding { kind: 2, space: ROOT_CBV_SPACE, lower: 2, upper: 2, structure: false }, 2));
        assert!(declared(&host, &Binding { kind: 4, space: ROOT_CBV_SPACE, lower: 1, upper: 1, structure: false }, 1));
        assert!(declared(&host, &Binding { kind: 4, space: ROOT_CBV_SPACE, lower: 255, upper: 255, structure: false }, 255));
        assert!(!declared(&host, &Binding { kind: 4, space: ROOT_CBV_SPACE, lower: 1, upper: 1, structure: true }, 1));
        assert!(!declared(&host, &Binding { kind: 4, space: ROOT_CBV_SPACE, lower: 252, upper: 252, structure: false }, 252));
        assert!(declared(&host, &Binding { kind: 7, space: ROOT_CBV_SPACE, lower: 4, upper: 4, structure: false }, 4));
        assert!(declared(&host, &Binding { kind: 1, space: SAMPLER_SPACE, lower: 0, upper: 0, structure: false }, 0));
        assert!(!declared(&host, &Binding { kind: 1, space: SAMPLER_SPACE, lower: 1, upper: 1, structure: false }, 1));
    }

    #[test]
    fn parse_psv0_rejects_missing_or_truncated_part() {
        // Minimal valid DXBC container with an empty DXIL part but no PSV0.
        let mut container = vec![0u8; 36 + 8];
        let total_len = (container.len() as u32).to_le_bytes();
        container[0..4].copy_from_slice(b"DXBC");
        container[20..22].copy_from_slice(&1u16.to_le_bytes());
        container[24..28].copy_from_slice(&total_len);
        container[28..32].copy_from_slice(&1u32.to_le_bytes());
        container[32..36].copy_from_slice(&36u32.to_le_bytes());
        container[36..40].copy_from_slice(b"DXIL");
        container[40..44].copy_from_slice(&0u32.to_le_bytes());
        let parsed = Container::parse(&container).unwrap();
        assert!(parse_psv0_bindings(&parsed).is_err());
    }
}
