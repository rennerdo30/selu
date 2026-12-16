//! Read-only local CASC access. No downloader or extraction pipeline is called.
mod hash;
pub mod keys;
mod local;
use hash::hashpath;
use local::*;
pub use local::{BuildInfo, parse_build_info};
use md5::{Digest, Md5};
use std::{
    collections::HashMap,
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
};
pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
pub mod blp;
/// An opened snapshot of the active product's local index and root.
pub struct Storage {
    install: PathBuf,
    keys: keys::Keyring,
    pub build: BuildInfo,
    root_entry_count: usize,
    /// Every enUS content key a file has, sorted by FileDataID (preserving root
    /// variant order per ID). A file can have several variants; only some are installed.
    content_keys: Vec<(u32, [u8; 16])>,
    index: CascIndex,
    encoding: EncodingFile,
    data: PathBuf,
    cache: PathBuf,
    names: HashMap<String, u32>,
    /// Sorted `(name_hash, Some(fdid) | None /* ambiguous */)` for enUS root entries.
    name_hashes: Vec<(u64, Option<u32>)>,
    atlas_cache: std::sync::OnceLock<std::result::Result<db2::AtlasIndex, String>>,
    global_strings_cache: std::sync::OnceLock<std::result::Result<db2::GlobalStrings, String>>,
}
fn key(value: &str) -> Result<[u8; 16]> {
    Ok(hex::decode(value)?
        .try_into()
        .map_err(|_| "invalid CASC key length")?)
}

struct ParsedCache {
    root_entry_count: usize,
    index: CascIndex,
    encoding: EncodingFile,
    content_keys: Vec<(u32, [u8; 16])>,
    name_hashes: Vec<(u64, Option<u32>)>,
}

const INDEX_CACHE_MAGIC: &[u8; 4] = b"SLGI";
const INDEX_CACHE_VERSION: u32 = 1;
const INDEX_CACHE_TRAILER: &[u8; 4] = b"END!";
const INDEX_CACHE_FILE: &str = "storage-index-v1.bin";

fn load_index_cache(
    path: &Path,
    encoding_ekey: &[u8; 16],
    root_ckey: &[u8; 16],
    idx_files: &[IdxFileInfo],
) -> Option<ParsedCache> {
    let bytes = std::fs::read(path).ok()?;
    let mut cur = 0usize;
    let take = |cur: &mut usize, n: usize| -> Option<&[u8]> {
        let end = cur.checked_add(n)?;
        let s = bytes.get(*cur..end)?;
        *cur = end;
        Some(s)
    };
    let read_u32 = |cur: &mut usize| -> Option<u32> {
        Some(u32::from_le_bytes(take(cur, 4)?.try_into().ok()?))
    };
    let read_u64 = |cur: &mut usize| -> Option<u64> {
        Some(u64::from_le_bytes(take(cur, 8)?.try_into().ok()?))
    };
    if take(&mut cur, 4)? != INDEX_CACHE_MAGIC {
        return None;
    }
    if read_u32(&mut cur)? != INDEX_CACHE_VERSION {
        return None;
    }
    if take(&mut cur, 16)? != encoding_ekey || take(&mut cur, 16)? != root_ckey {
        return None;
    }
    let fp_len = read_u32(&mut cur)? as usize;
    if fp_len != idx_files.len() {
        return None;
    }
    for info in idx_files {
        let bucket = take(&mut cur, 1)?[0];
        let version = read_u32(&mut cur)?;
        let len = read_u64(&mut cur)?;
        if bucket != info.bucket || version != info.version || len != info.len {
            return None;
        }
    }
    let root_entry_count = usize::try_from(read_u64(&mut cur)?).ok()?;

    let idx_len = read_u32(&mut cur)? as usize;
    let idx_bytes = take(&mut cur, idx_len.checked_mul(25)?)?;
    let mut idx_entries = Vec::with_capacity(idx_len);
    for chunk in idx_bytes.as_chunks::<25>().0 {
        let k: [u8; 9] = chunk[0..9].try_into().ok()?;
        let archive_number = u32::from_le_bytes(chunk[9..13].try_into().ok()?);
        let archive_offset = u64::from_le_bytes(chunk[13..21].try_into().ok()?);
        let size = u32::from_le_bytes(chunk[21..25].try_into().ok()?);
        idx_entries.push((
            k,
            IndexEntry {
                archive_number,
                archive_offset,
                size,
            },
        ));
    }

    let enc_len = read_u32(&mut cur)? as usize;
    let enc_bytes = take(&mut cur, enc_len.checked_mul(22)?)?;
    let mut enc_entries = Vec::with_capacity(enc_len);
    for chunk in enc_bytes.as_chunks::<22>().0 {
        let c: [u8; 16] = chunk[0..16].try_into().ok()?;
        let offset = u32::from_le_bytes(chunk[16..20].try_into().ok()?);
        let count = u16::from_le_bytes(chunk[20..22].try_into().ok()?);
        enc_entries.push((c, offset, count));
    }

    let ekey_len = read_u32(&mut cur)? as usize;
    let ekey_bytes = take(&mut cur, ekey_len.checked_mul(16)?)?;
    let mut ekeys = Vec::with_capacity(ekey_len);
    for chunk in ekey_bytes.as_chunks::<16>().0 {
        ekeys.push(*chunk);
    }

    let ck_len = read_u32(&mut cur)? as usize;
    let ck_bytes = take(&mut cur, ck_len.checked_mul(20)?)?;
    let mut content_keys = Vec::with_capacity(ck_len);
    for chunk in ck_bytes.as_chunks::<20>().0 {
        let id = u32::from_le_bytes(chunk[0..4].try_into().ok()?);
        let ck: [u8; 16] = chunk[4..20].try_into().ok()?;
        content_keys.push((id, ck));
    }

    let nh_len = read_u32(&mut cur)? as usize;
    let nh_bytes = take(&mut cur, nh_len.checked_mul(13)?)?;
    let mut name_hashes = Vec::with_capacity(nh_len);
    for chunk in nh_bytes.as_chunks::<13>().0 {
        let hash = u64::from_le_bytes(chunk[0..8].try_into().ok()?);
        let tag = chunk[8];
        let val = u32::from_le_bytes(chunk[9..13].try_into().ok()?);
        let entry = match tag {
            0 => None,
            1 => Some(val),
            _ => return None,
        };
        name_hashes.push((hash, entry));
    }

    if take(&mut cur, 4)? != INDEX_CACHE_TRAILER || cur != bytes.len() {
        return None;
    }
    Some(ParsedCache {
        root_entry_count,
        index: CascIndex::from_sorted(idx_entries),
        encoding: EncodingFile::from_parts(enc_entries, ekeys),
        content_keys,
        name_hashes,
    })
}

struct IndexCacheData<'a> {
    encoding_ekey: &'a [u8; 16],
    root_ckey: &'a [u8; 16],
    idx_files: &'a [IdxFileInfo],
    root_entry_count: usize,
    index: &'a CascIndex,
    encoding: &'a EncodingFile,
    content_keys: &'a [(u32, [u8; 16])],
    name_hashes: &'a [(u64, Option<u32>)],
}

fn save_index_cache(dir: &Path, data: &IndexCacheData<'_>) -> std::io::Result<()> {
    let IndexCacheData {
        encoding_ekey,
        root_ckey,
        idx_files,
        root_entry_count,
        index,
        encoding,
        content_keys,
        name_hashes,
    } = *data;
    let idx_entries = index.entries();
    let (enc_entries, ekeys) = encoding.parts();
    let total_bytes = 4
        + 4
        + 16
        + 16
        + 4
        + idx_files.len() * 13
        + 8
        + 4
        + idx_entries.len() * 25
        + 4
        + enc_entries.len() * 22
        + 4
        + ekeys.len() * 16
        + 4
        + content_keys.len() * 20
        + 4
        + name_hashes.len() * 13
        + 4;
    let mut buf = Vec::with_capacity(total_bytes);
    buf.extend_from_slice(INDEX_CACHE_MAGIC);
    buf.extend_from_slice(&INDEX_CACHE_VERSION.to_le_bytes());
    buf.extend_from_slice(encoding_ekey);
    buf.extend_from_slice(root_ckey);
    buf.extend_from_slice(&(idx_files.len() as u32).to_le_bytes());
    for info in idx_files {
        buf.push(info.bucket);
        buf.extend_from_slice(&info.version.to_le_bytes());
        buf.extend_from_slice(&info.len.to_le_bytes());
    }
    buf.extend_from_slice(&(root_entry_count as u64).to_le_bytes());

    buf.extend_from_slice(&(idx_entries.len() as u32).to_le_bytes());
    for (k, e) in idx_entries {
        buf.extend_from_slice(k);
        buf.extend_from_slice(&e.archive_number.to_le_bytes());
        buf.extend_from_slice(&e.archive_offset.to_le_bytes());
        buf.extend_from_slice(&e.size.to_le_bytes());
    }

    buf.extend_from_slice(&(enc_entries.len() as u32).to_le_bytes());
    for (c, offset, count) in enc_entries {
        buf.extend_from_slice(c);
        buf.extend_from_slice(&offset.to_le_bytes());
        buf.extend_from_slice(&count.to_le_bytes());
    }

    buf.extend_from_slice(&(ekeys.len() as u32).to_le_bytes());
    for ek in ekeys {
        buf.extend_from_slice(ek);
    }

    buf.extend_from_slice(&(content_keys.len() as u32).to_le_bytes());
    for (id, ck) in content_keys {
        buf.extend_from_slice(&id.to_le_bytes());
        buf.extend_from_slice(ck);
    }

    buf.extend_from_slice(&(name_hashes.len() as u32).to_le_bytes());
    for (hash, id) in name_hashes {
        buf.extend_from_slice(&hash.to_le_bytes());
        match id {
            Some(v) => {
                buf.push(1);
                buf.extend_from_slice(&v.to_le_bytes());
            }
            None => {
                buf.push(0);
                buf.extend_from_slice(&0u32.to_le_bytes());
            }
        }
    }

    buf.extend_from_slice(INDEX_CACHE_TRAILER);
    std::fs::create_dir_all(dir)?;
    let tmp = dir.join(format!(
        "{INDEX_CACHE_FILE}.tmp.{}.{:p}",
        std::process::id(),
        &buf
    ));
    let dest = dir.join(INDEX_CACHE_FILE);
    if let Err(e) = std::fs::write(&tmp, &buf) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    if std::fs::rename(&tmp, &dest).is_err() {
        let _ = std::fs::remove_file(&dest);
        if let Err(e) = std::fs::rename(&tmp, &dest) {
            let _ = std::fs::remove_file(&tmp);
            return Err(e);
        }
    }
    Ok(())
}

fn profile_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| {
        let on = std::env::var_os("SELU_STUDIO_PROFILE").is_some();
        if on {
            eprintln!("SELU_STUDIO_PROFILE active (selu-gamedata)");
        }
        on
    })
}

impl Storage {
    /// Fast validation (< 1 ms) that `install` has an active build for `product`,
    /// its build config is readable, and any supplied key file parses cleanly,
    /// without opening or parsing CASC indexes yet.
    pub fn validate_target(
        install: &Path,
        product: &str,
        key_file: Option<&Path>,
    ) -> Result<BuildInfo> {
        if let Some(path) = key_file {
            let _ = keys::Keyring::load(path)?;
        }
        let builds = parse_build_info(&std::fs::read_to_string(install.join(".build.info"))?)?;
        let mut matches = builds
            .into_iter()
            .filter(|b| b.active && b.product == product);
        let build = matches.next().ok_or("no active build for product")?;
        if matches.next().is_some() {
            return Err("ambiguous active builds".into());
        }
        let build_key = key(&build.build_key)?;
        let _ = parse_config(&std::fs::read_to_string(
            install
                .join("Data")
                .join(config_path(&hex::encode(build_key))),
        )?)?;
        Ok(build)
    }
    pub fn open(install: &Path, product: &str, listfile: Option<&Path>) -> Result<Self> {
        Self::open_with_key_file(install, product, listfile, None)
    }
    pub fn open_with_key_file(
        install: &Path,
        product: &str,
        listfile: Option<&Path>,
        key_file: Option<&Path>,
    ) -> Result<Self> {
        let profile = profile_enabled();
        let t_total = profile.then(std::time::Instant::now);
        let keys = key_file
            .map(keys::Keyring::load)
            .transpose()?
            .unwrap_or_default();
        let builds = parse_build_info(&std::fs::read_to_string(install.join(".build.info"))?)?;
        let mut matches = builds
            .into_iter()
            .filter(|b| b.active && b.product == product);
        let build = matches.next().ok_or("no active build for product")?;
        if matches.next().is_some() {
            return Err("ambiguous active builds".into());
        }
        let build_key = key(&build.build_key)?;
        let config = parse_config(&std::fs::read_to_string(
            install
                .join("Data")
                .join(config_path(&hex::encode(build_key))),
        )?)?;
        let encoding_ekey = key(&config.encoding_ekey)?;
        let root_key = key(&config.root_ckey)?;
        let cache =
            PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or("LOCALAPPDATA unavailable")?)
                .join("Selu/gamedata")
                .join(hex::encode(product.as_bytes()))
                .join(hex::encode(build_key));
        let data = install.join("Data/data");
        let idx_files = CascIndex::scan_files(&data)?;
        let d_build_config = t_total.map(|t| t.elapsed());

        let mut names = HashMap::new();
        if let Some(file) = listfile {
            for line in std::fs::read_to_string(file)?.lines() {
                let (id, path) = line.split_once(';').ok_or("invalid listfile row")?;
                names.insert(normalize(path), id.parse()?);
            }
        }

        // Only unkeyed sessions may use the per-build on-disk index cache.
        if keys.is_empty()
            && let Some(cached) = load_index_cache(
                &cache.join(INDEX_CACHE_FILE),
                &encoding_ekey,
                &root_key,
                &idx_files,
            )
        {
            if let Some(t_total) = t_total {
                let total = t_total.elapsed();
                let build_config = d_build_config.unwrap_or_default();
                let cache_read = total.saturating_sub(build_config);
                eprintln!(
                    "STUDIO_PROFILE casc.open product={product} cache=hit total={:.2}ms build_config={:.2}ms cache_read={:.2}ms root_entries={}",
                    total.as_secs_f64() * 1e3,
                    build_config.as_secs_f64() * 1e3,
                    cache_read.as_secs_f64() * 1e3,
                    cached.root_entry_count,
                );
            }
            return Ok(Self {
                install: install.to_path_buf(),
                keys,
                cache,
                build,
                root_entry_count: cached.root_entry_count,
                content_keys: cached.content_keys,
                index: cached.index,
                encoding: cached.encoding,
                data,
                names,
                name_hashes: cached.name_hashes,
                atlas_cache: std::sync::OnceLock::new(),
                global_strings_cache: std::sync::OnceLock::new(),
            });
        }

        let t_idx = profile.then(std::time::Instant::now);
        let index = CascIndex::load_files(&idx_files)?;
        let d_idx = t_idx.map(|t| t.elapsed());

        let read = |ekey: &[u8]| -> Result<Vec<u8>> {
            let entry = index.find(ekey).ok_or("encoding key absent locally")?;
            read_entry_with_keys(
                &data,
                entry.archive_number,
                entry.archive_offset,
                entry.size,
                &keys,
            )
        };
        let t_enc = profile.then(std::time::Instant::now);
        let encoding = EncodingFile::parse(&read(&encoding_ekey)?)?;
        let d_enc = t_enc.map(|t| t.elapsed());
        let t_root = profile.then(std::time::Instant::now);
        let enc_ekeys = encoding
            .find_ekeys(&root_key)
            .ok_or("root absent locally")?;
        let root = RootFile::parse(&read(enc_ekeys.first().ok_or("root encoding missing")?)?)?;
        let d_root = t_root.map(|t| t.elapsed());
        let t_maps = profile.then(std::time::Instant::now);
        let name_hashes = index_names(root.iter_all());
        let root_entry_count = root.len();
        let content_keys = index_content_keys(root.iter_all());
        let d_maps = t_maps.map(|t| t.elapsed());

        if keys.is_empty() {
            let _ = save_index_cache(
                &cache,
                &IndexCacheData {
                    encoding_ekey: &encoding_ekey,
                    root_ckey: &root_key,
                    idx_files: &idx_files,
                    root_entry_count,
                    index: &index,
                    encoding: &encoding,
                    content_keys: &content_keys,
                    name_hashes: &name_hashes,
                },
            );
        }
        if let Some(t_total) = t_total {
            let total = t_total.elapsed();
            let build_config = d_build_config.unwrap_or_default();
            let idx = d_idx.unwrap_or_default();
            let enc_d = d_enc.unwrap_or_default();
            let root_d = d_root.unwrap_or_default();
            let maps = d_maps.unwrap_or_default();
            let unattr = total.saturating_sub(build_config + idx + enc_d + root_d + maps);
            eprintln!(
                "STUDIO_PROFILE casc.open product={product} cache=miss total={:.2}ms build_config={:.2}ms idx_load={:.2}ms encoding={:.2}ms root={:.2}ms maps={:.2}ms cache_write_unattr={:.2}ms root_entries={root_entry_count}",
                total.as_secs_f64() * 1e3,
                build_config.as_secs_f64() * 1e3,
                idx.as_secs_f64() * 1e3,
                enc_d.as_secs_f64() * 1e3,
                root_d.as_secs_f64() * 1e3,
                maps.as_secs_f64() * 1e3,
                unattr.as_secs_f64() * 1e3,
            );
        }
        Ok(Self {
            install: install.to_path_buf(),
            keys,
            cache,
            build,
            root_entry_count,
            content_keys,
            index,
            encoding,
            data,
            names,
            name_hashes,
            atlas_cache: std::sync::OnceLock::new(),
            global_strings_cache: std::sync::OnceLock::new(),
        })
    }
    pub fn entry_count(&self) -> usize {
        self.root_entry_count
    }
    pub fn install_root(&self) -> &Path {
        &self.install
    }
    /// Keyed sessions must not publish decrypted content to shared caches.
    pub fn uses_user_keys(&self) -> bool {
        !self.keys.is_empty()
    }
    pub fn resolve(&self, path: &str) -> Result<u32> {
        let path = normalize(path);
        let hash = hashpath(&path);
        match self
            .name_hashes
            .binary_search_by_key(&hash, |(h, _)| *h)
            .ok()
            .map(|i| self.name_hashes[i].1)
        {
            Some(Some(id)) => Ok(id),
            None => self.names.get(&path).copied().ok_or_else(|| {
                "path has no root name hash; provide an explicit local listfile or FileDataID"
                    .into()
            }),
            Some(None) => Err("ambiguous root name hash".into()),
        }
    }
    pub fn read_path(&self, path: &str) -> Result<Vec<u8>> {
        self.read(self.resolve(path)?)
    }
    fn content_keys_for(&self, id: u32) -> &[(u32, [u8; 16])] {
        let start = self.content_keys.partition_point(|(k, _)| *k < id);
        let mut end = start;
        while end < self.content_keys.len() && self.content_keys[end].0 == id {
            end += 1;
        }
        &self.content_keys[start..end]
    }
    /// Availability from this immutable local index; payload integrity is still
    /// checked by read(). Does not download or decode candidate texture sheets.
    pub fn has_local_file(&self, id: u32) -> bool {
        let keys = self.content_keys_for(id);
        if keys.is_empty() {
            return false;
        }
        keys.iter().any(|(_, ckey)| {
            self.cache.join(hex::encode(ckey)).is_file()
                || self.encoding.find_ekeys(ckey).is_some_and(|ekeys| {
                    ekeys.iter().any(|ekey| {
                        self.index
                            .find(ekey)
                            .is_some_and(|entry| local_entry_present(&self.data, entry, ekey))
                    })
                })
        })
    }
    pub fn read(&self, id: u32) -> Result<Vec<u8>> {
        let keys = self.content_keys_for(id);
        if keys.is_empty() {
            return Err("FileDataID absent for enUS".into());
        }
        // The first variant that is installed locally is the one the client
        // on this machine uses.
        let mut failure = None;
        for (_, ckey) in keys {
            match self.read_content(ckey) {
                Ok(Some(bytes)) => return Ok(bytes),
                Ok(None) => {}
                Err(error) => failure = Some(error),
            }
        }
        Err(failure.unwrap_or_else(|| "file not installed locally".into()))
    }
    fn read_content(&self, ckey: &[u8; 16]) -> Result<Option<Vec<u8>>> {
        let cache = self.cache.join(hex::encode(ckey));
        if self.keys.is_empty()
            && let Ok(bytes) = std::fs::read(&cache)
            && Md5::digest(&bytes).as_slice() == ckey
        {
            return Ok(Some(bytes));
        }
        let Some(ekeys) = self.encoding.find_ekeys(ckey) else {
            return Ok(None);
        };
        let mut failure = None;
        for ekey in ekeys {
            if let Some(e) = self.index.find(ekey) {
                let result = read_entry_with_keys(
                    &self.data,
                    e.archive_number,
                    e.archive_offset,
                    e.size,
                    &self.keys,
                );
                match result {
                    Ok(bytes) => {
                        if Md5::digest(&bytes).as_slice() != ckey {
                            failure = Some("decoded CASC content hash mismatch".into());
                            continue;
                        }
                        if self.keys.is_empty() {
                            std::fs::create_dir_all(&self.cache)?;
                            std::fs::write(&cache, &bytes)?;
                        }
                        return Ok(Some(bytes));
                    }
                    Err(error) => failure = Some(error),
                }
            }
        }
        match failure {
            Some(error) => Err(error),
            None => Ok(None),
        }
    }
}
fn index_content_keys<'a>(
    entries: impl Iterator<Item = (u32, &'a RootEntry)>,
) -> Vec<(u32, [u8; 16])> {
    let mut pairs: Vec<(u32, [u8; 16])> = entries
        .filter(|(_, e)| e.locale_flags.matches(LocaleFlags::EN_US))
        .map(|(id, e)| (id, e.ckey))
        .collect();
    // Stable sort preserves root variant priority for each FileDataID.
    pairs.sort_by_key(|(id, _)| *id);
    // Deduplicate identical ckeys within each FileDataID while keeping first occurrence order.
    let mut out = Vec::with_capacity(pairs.len());
    let mut i = 0;
    while i < pairs.len() {
        let id = pairs[i].0;
        let group_start = out.len();
        while i < pairs.len() && pairs[i].0 == id {
            let ck = pairs[i].1;
            if !out[group_start..]
                .iter()
                .any(|(_, existing)| existing == &ck)
            {
                out.push((id, ck));
            }
            i += 1;
        }
    }
    out
}
fn index_names<'a>(entries: impl Iterator<Item = (u32, &'a RootEntry)>) -> Vec<(u64, Option<u32>)> {
    let mut raw: Vec<(u64, u32)> = entries
        .filter_map(|(id, entry)| {
            entry
                .locale_flags
                .matches(LocaleFlags::EN_US)
                .then_some(entry.name_hash)
                .flatten()
                .map(|hash| (hash, id))
        })
        .collect();
    raw.sort_unstable_by_key(|(hash, _)| *hash);
    let mut out: Vec<(u64, Option<u32>)> = Vec::with_capacity(raw.len());
    for (hash, id) in raw {
        if let Some(last) = out.last_mut()
            && last.0 == hash
        {
            if last.1 != Some(id) {
                last.1 = None;
            }
        } else {
            out.push((hash, Some(id)));
        }
    }
    out
}
fn normalize(path: &str) -> String {
    path.replace('/', "\\").to_ascii_lowercase()
}
// CascLib BLTE_ENCODED_HEADER: reversed EKey, 30-byte span header, BLTE.
// https://github.com/ladislav-zezula/CascLib/blob/master/src/CascStructs.h
// Local index keys have only nine bytes; a prefix hit alone is insufficient.
fn local_entry_present(data: &Path, entry: &IndexEntry, ekey: &[u8; 16]) -> bool {
    let check = || -> std::io::Result<bool> {
        let mut file = std::fs::File::open(data.join(format!("data.{:03}", entry.archive_number)))?;
        let Some(end) = entry.archive_offset.checked_add(u64::from(entry.size)) else {
            return Ok(false);
        };
        if entry.size < 34 || file.metadata()?.len() < end {
            return Ok(false);
        }
        file.seek(SeekFrom::Start(entry.archive_offset))?;
        let mut header = [0u8; 34];
        file.read_exact(&mut header)?;
        // Usual layout: the 30-byte entry header (reversed key first), then
        // BLTE. Some entries in current clients are indexed at the BLTE data
        // itself, with the header in front of it; the caller's MD5 check of
        // the decoded content decides.
        Ok(
            (header[..16].iter().rev().eq(ekey.iter()) && &header[30..] == b"BLTE")
                || &header[..4] == b"BLTE",
        )
    };
    check().unwrap_or(false)
}
#[cfg(test)]
fn read_entry(data: &Path, archive: u32, offset: u64, size: u32) -> Result<Vec<u8>> {
    read_entry_with_keys(data, archive, offset, size, &keys::Keyring::default())
}
fn read_entry_with_keys(
    data: &Path,
    archive: u32,
    offset: u64,
    size: u32,
    keys: &keys::Keyring,
) -> Result<Vec<u8>> {
    if !(8..=268_435_456).contains(&size) {
        return Err("invalid or oversized CASC entry".into());
    }
    let mut file = std::fs::File::open(data.join(format!("data.{archive:03}")))?;
    // See local_entry_present: an entry is indexed either at its header or
    // at its BLTE data.
    file.seek(SeekFrom::Start(offset))?;
    let mut magic = [0u8; 4];
    file.read_exact(&mut magic)?;
    // Indexed at the data, the size covers the BLTE data alone.
    let (start, len) = if &magic == b"BLTE" {
        (offset, size as usize)
    } else {
        let len = (size as usize)
            .checked_sub(30)
            .ok_or("invalid or oversized CASC entry")?;
        (offset.checked_add(30).ok_or("offset overflow")?, len)
    };
    file.seek(SeekFrom::Start(start))?;
    let mut bytes = vec![0; len];
    file.read_exact(&mut bytes)?;
    local::decode_blte_with_keys(&bytes, keys)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn entries_indexed_at_their_blte_data_are_read() {
        // Current clients index some entries at the BLTE data itself, with
        // the 30-byte header (key zeroed) in front; the size is the data's.
        let root = std::env::temp_dir().join(format!("selu-entry-data-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let mut bytes = vec![0u8; 30];
        bytes.extend_from_slice(b"BLTE\0\0\0\0Nhello");
        std::fs::write(root.join("data.000"), &bytes).unwrap();
        let entry = IndexEntry {
            archive_number: 0,
            archive_offset: 30,
            size: 14,
        };
        assert!(
            !local_entry_present(&root, &entry, &[7; 16]),
            "shorter than a header"
        );
        assert_eq!(read_entry(&root, 0, 30, 14).unwrap(), b"hello");
        // The usual layout still reads after the header.
        let mut usual = vec![0u8; 30];
        usual.extend_from_slice(b"BLTE\0\0\0\0Nworld");
        std::fs::write(root.join("data.001"), &usual).unwrap();
        assert_eq!(read_entry(&root, 1, 0, 44).unwrap(), b"world");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn availability_rejects_prefix_collisions_and_truncated_entries() {
        let root = std::env::temp_dir().join(format!("selu-entry-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let ekey = std::array::from_fn(|index| index as u8);
        let entry = IndexEntry {
            archive_number: 0,
            archive_offset: 0,
            size: 34,
        };
        let mut bytes = vec![0; 34];
        for index in 0..16 {
            bytes[index] = ekey[15 - index];
        }
        bytes[30..].copy_from_slice(b"BLTE");
        let file = root.join("data.000");
        std::fs::write(&file, &bytes).unwrap();
        assert!(local_entry_present(&root, &entry, &ekey));
        let mut collision = ekey;
        collision[15] = 99;
        assert!(!local_entry_present(&root, &entry, &collision));
        bytes.pop();
        std::fs::write(&file, &bytes).unwrap();
        assert!(!local_entry_present(&root, &entry, &ekey));
        std::fs::remove_file(file).unwrap();
        std::fs::remove_dir(root).unwrap();
    }
    #[test]
    fn root_name_index_preserves_locale_and_ambiguity() {
        let entries = [
            (
                1,
                RootEntry {
                    ckey: [0; 16],
                    name_hash: Some(10),
                    locale_flags: LocaleFlags::EN_US,
                },
            ),
            (
                1,
                RootEntry {
                    ckey: [0; 16],
                    name_hash: Some(10),
                    locale_flags: LocaleFlags(0),
                },
            ),
            (
                2,
                RootEntry {
                    ckey: [0; 16],
                    name_hash: Some(20),
                    locale_flags: LocaleFlags::EN_US,
                },
            ),
            (
                3,
                RootEntry {
                    ckey: [0; 16],
                    name_hash: Some(20),
                    locale_flags: LocaleFlags::EN_US,
                },
            ),
            (
                4,
                RootEntry {
                    ckey: [0; 16],
                    name_hash: Some(30),
                    locale_flags: LocaleFlags(4),
                },
            ),
        ];
        let index = index_names(entries.iter().map(|(id, entry)| (*id, entry)));
        let lookup = |h: u64| {
            index
                .binary_search_by_key(&h, |(k, _)| *k)
                .ok()
                .map(|i| index[i].1)
        };
        assert_eq!(lookup(10), Some(Some(1)));
        assert_eq!(lookup(20), Some(None));
        assert_eq!(lookup(30), None);
    }
    #[test]
    fn index_cache_round_trips_and_invalidates_on_idx_or_key_change() {
        let dir = std::env::temp_dir().join(format!("selu-index-cache-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let encoding_ekey = [1u8; 16];
        let root_ckey = [2u8; 16];
        let idx_files = vec![IdxFileInfo {
            bucket: 3,
            version: 7,
            len: 1024,
            path: dir.join("0300000007.idx"),
        }];
        let index = CascIndex::from_sorted(vec![(
            [9u8; 9],
            IndexEntry {
                archive_number: 2,
                archive_offset: 4096,
                size: 512,
            },
        )]);
        let encoding = EncodingFile::from_parts(vec![([4u8; 16], 0, 1)], vec![[5u8; 16]]);
        let content_keys = vec![(42u32, [4u8; 16]), (42u32, [6u8; 16])];
        let name_hashes = vec![(100u64, Some(42u32)), (200u64, None)];
        save_index_cache(
            &dir,
            &IndexCacheData {
                encoding_ekey: &encoding_ekey,
                root_ckey: &root_ckey,
                idx_files: &idx_files,
                root_entry_count: 2,
                index: &index,
                encoding: &encoding,
                content_keys: &content_keys,
                name_hashes: &name_hashes,
            },
        )
        .unwrap();
        let file = dir.join(INDEX_CACHE_FILE);
        let loaded = load_index_cache(&file, &encoding_ekey, &root_ckey, &idx_files).unwrap();
        assert_eq!(loaded.root_entry_count, 2);
        assert_eq!(loaded.index.find(&[9u8; 16]).unwrap().archive_offset, 4096);
        assert_eq!(
            loaded.encoding.find_ekeys(&[4u8; 16]).unwrap(),
            &[[5u8; 16]]
        );
        assert_eq!(loaded.content_keys, content_keys);
        assert_eq!(loaded.name_hashes, name_hashes);
        // Any idx version/size mismatch or key mismatch invalidates cleanly.
        let mut changed_idx = idx_files;
        changed_idx[0].version = 8;
        assert!(load_index_cache(&file, &encoding_ekey, &root_ckey, &changed_idx).is_none());
        changed_idx[0].version = 7;
        assert!(load_index_cache(&file, &[99u8; 16], &root_ckey, &changed_idx).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
    #[test]
    fn validate_target_checks_build_info_and_config_without_idx_files() {
        let root = std::env::temp_dir().join(format!("selu-validate-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let build_key = "0123456789abcdef0123456789abcdef";
        std::fs::create_dir_all(root.join("Data/config/01/23")).unwrap();
        std::fs::write(
            root.join(".build.info"),
            format!("Product!STRING:0|Version!STRING:0|Build Key!HEX:16|Active!DEC:1\nwow|12.0.0.1|{build_key}|1\n"),
        )
        .unwrap();
        std::fs::write(
            root.join("Data/config/01/23").join(build_key),
            "root = aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\nencoding = bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb cccccccccccccccccccccccccccccccc\n",
        )
        .unwrap();
        let info = Storage::validate_target(&root, "wow", None).unwrap();
        assert_eq!(info.product, "wow");
        assert!(Storage::validate_target(&root, "wowf", None).is_err());
        let _ = std::fs::remove_dir_all(&root);
    }
    #[test]
    fn malformed_build_and_keys_fail() {
        assert!(key("../bad").is_err());
        assert!(parse_build_info("").is_err());
    }
    #[test]
    fn path_hash_normalizes() {
        assert_eq!(
            hashpath(&normalize("Fonts/FRIZQT__.TTF")),
            hashpath("FONTS\\FRIZQT__.TTF")
        );
    }
    #[test]
    #[ignore = "needs a local install: SELU_WOW_CLIENT=<game folder>"]
    fn forever_font() {
        let s = Storage::open(
            &std::path::PathBuf::from(
                std::env::var("SELU_WOW_CLIENT").expect("set SELU_WOW_CLIENT to the game folder"),
            ),
            "wowf",
            None,
        )
        .unwrap();
        assert!(s.read_path("Fonts/FRIZQT__.TTF").unwrap().len() > 1000);
    }
}

struct Config {
    encoding_ekey: String,
    root_ckey: String,
}
fn parse_config(text: &str) -> Result<Config> {
    let values: HashMap<_, _> = text.lines().filter_map(|l| l.split_once(" = ")).collect();
    Ok(Config {
        encoding_ekey: values
            .get("encoding")
            .and_then(|s| s.split_whitespace().nth(1))
            .ok_or("missing encoding key")?
            .into(),
        root_ckey: values.get("root").ok_or("missing root key")?.to_string(),
    })
}
fn config_path(k: &str) -> PathBuf {
    PathBuf::from("config").join(&k[..2]).join(&k[2..4]).join(k)
}
pub mod db2;

pub mod discovery;
