//! Bounded asset sources shared by simulator probes, fonts and future client storage.
use std::{
    cell::RefCell,
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, Mutex, OnceLock, Weak},
};
#[derive(Clone, Debug)]
pub enum Lookup {
    Found(Arc<[u8]>),
    Unavailable,
    Missing,
}
pub struct Resolver {
    sources: Vec<Source>,
    atlases: RefCell<HashMap<String, Option<selu_gamedata::db2::Atlas>>>,
    cache: RefCell<HashMap<String, Lookup>>,
}
type StorageSlot = OnceLock<Result<Arc<selu_gamedata::Storage>, String>>;

#[derive(Clone)]
pub struct ClientHandle {
    root: PathBuf,
    product: String,
    key_file: Option<PathBuf>,
    slot: Arc<StorageSlot>,
}

impl ClientHandle {
    fn open(&self) -> Option<Arc<selu_gamedata::Storage>> {
        let result = self.slot.get_or_init(|| {
            let _profile = crate::profile::Span::new("assets.client_index");
            let opened = if let Some(path) = &self.key_file {
                selu_gamedata::Storage::open_with_key_file(
                    &self.root,
                    &self.product,
                    None,
                    Some(path),
                )
            } else {
                selu_gamedata::Storage::open(&self.root, &self.product, None)
            };
            opened.map(Arc::new).map_err(|e| e.to_string())
        });
        result.as_ref().ok().cloned()
    }
}

pub enum Source {
    AddonMedia(PathBuf),
    /// Local, read-only client storage opened lazily on first client-asset lookup
    /// (or warmed on a background thread); None preserves explicit offline placeholders.
    ClientStorage(Option<ClientHandle>),
}
impl Resolver {
    fn client_handle(&self) -> Option<&ClientHandle> {
        self.sources.iter().find_map(|source| match source {
            Source::ClientStorage(Some(handle)) => Some(handle),
            _ => None,
        })
    }
    pub fn client_storage(&self) -> Option<Arc<selu_gamedata::Storage>> {
        self.client_handle().and_then(ClientHandle::open)
    }
    /// Warm the configured client storage on a background thread so Studio can
    /// open its window immediately while CASC indexes load concurrently.
    pub fn prefetch_client(&self) {
        let Some(handle) = self.client_handle().cloned() else {
            return;
        };
        if handle.slot.get().is_some() {
            return;
        }
        let _ = std::thread::Builder::new()
            .name("selu-casc-open".into())
            .spawn(move || {
                let _ = handle.open();
            });
    }
    pub fn open_client(&mut self, root: &std::path::Path, product: &str) -> Result<(), String> {
        self.open_client_with_keys(root, product, None)
    }
    pub fn open_client_with_keys(
        &mut self,
        root: &std::path::Path,
        product: &str,
        key_file: Option<&std::path::Path>,
    ) -> Result<(), String> {
        let canonical = root.canonicalize().map_err(|e| e.to_string())?;
        selu_gamedata::Storage::validate_target(&canonical, product, key_file)
            .map_err(|e| e.to_string())?;
        let slot = if key_file.is_some() {
            // Keyed sessions stay isolated and never share cached storage handles.
            Arc::new(OnceLock::new())
        } else {
            // Studio and its worker share one lazy read-only index slot per (install, product).
            type Key = (PathBuf, String);
            type Index = HashMap<Key, Weak<StorageSlot>>;
            static INDEXES: OnceLock<Mutex<Index>> = OnceLock::new();
            let key = (canonical.clone(), product.to_owned());
            let mut indexes = INDEXES
                .get_or_init(Mutex::default)
                .lock()
                .map_err(|e| e.to_string())?;
            indexes.retain(|_, value| value.strong_count() > 0);
            if let Some(slot) = indexes.get(&key).and_then(Weak::upgrade) {
                slot
            } else {
                let slot = Arc::new(OnceLock::new());
                indexes.insert(key, Arc::downgrade(&slot));
                slot
            }
        };
        let handle = ClientHandle {
            root: canonical,
            product: product.to_owned(),
            key_file: key_file.map(PathBuf::from),
            slot,
        };
        self.sources
            .retain(|s| !matches!(s, Source::ClientStorage(_)));
        self.sources.push(Source::ClientStorage(Some(handle)));
        self.cache.get_mut().clear();
        self.atlases.get_mut().clear();
        Ok(())
    }
    pub fn file_id(&self, name: &str) -> Option<u32> {
        if let Ok(id) = name.parse() {
            return Some(id);
        }
        let storage = self.client_storage()?;
        storage
            .resolve(name)
            .or_else(|_| storage.resolve(&format!("{name}.blp")))
            .ok()
    }
    pub fn atlas(&self, name: &str) -> Option<selu_gamedata::db2::Atlas> {
        if let Some(value) = self.atlases.borrow().get(name) {
            return value.clone();
        }
        let _profile = crate::profile::Span::new("atlas.lookup_uncached");
        let result = self
            .client_storage()
            .and_then(|storage| storage.atlas(name).ok());
        self.atlases
            .borrow_mut()
            .insert(name.into(), result.clone());
        result
    }
    pub fn add_addon(&mut self, root: PathBuf) {
        // Resolution compares canonical candidates with the sandbox root.
        // GUI paths can be relative or lack Windows' extended-path prefix.
        let Ok(root) = root.canonicalize() else {
            return;
        };
        if !self
            .sources
            .iter()
            .any(|s| matches!(s, Source::AddonMedia(p) if p == &root))
        {
            let at = self
                .sources
                .iter()
                .position(|s| matches!(s, Source::ClientStorage(_)))
                .unwrap_or(self.sources.len());
            self.sources.insert(at, Source::AddonMedia(root));
            self.cache.get_mut().clear();
        }
    }
    pub fn lookup(&self, path: &str) -> Lookup {
        let normalized = path.replace('\\', "/");
        let key = normalized.to_ascii_lowercase();
        if let Some(value) = self.cache.borrow().get(&key) {
            return value.clone();
        }
        let invalid = normalized
            .split('/')
            .any(|p| p.is_empty() || p == ".." || p == "." || p.contains(':'));
        let value = if invalid {
            Lookup::Missing
        } else {
            let mut result = Lookup::Missing;
            for source in &self.sources {
                match source.lookup(&normalized) {
                    found @ Lookup::Found(_) => {
                        result = found;
                        break;
                    }
                    Lookup::Unavailable => result = Lookup::Unavailable,
                    Lookup::Missing => {}
                }
            }
            result
        };
        if self.cache.borrow().len() >= 128 {
            self.cache.borrow_mut().clear();
        }
        self.cache.borrow_mut().insert(key, value.clone());
        value
    }
}

impl Default for Resolver {
    fn default() -> Self {
        Self {
            atlases: RefCell::default(),
            sources: vec![Source::ClientStorage(None)],
            cache: RefCell::default(),
        }
    }
}
impl Source {
    fn lookup(&self, name: &str) -> Lookup {
        let key = name.to_ascii_lowercase();
        let client = key.starts_with("interface/")
            || key.starts_with("fonts/")
            || key.parse::<u32>().is_ok();
        match self {
            Self::ClientStorage(handle) => {
                if client && let Some(storage) = handle.as_ref().and_then(ClientHandle::open) {
                    let read = |path: &str| {
                        if let Ok(id) = path.parse::<u32>() {
                            storage.read(id)
                        } else {
                            storage.read_path(path)
                        }
                    };
                    for candidate in [name.to_owned(), format!("{name}.blp")] {
                        if let Ok(bytes) = read(&candidate) {
                            return Lookup::Found(bytes.into());
                        }
                    }
                    return Lookup::Missing;
                }
                if client && !key.starts_with("interface/addons/") {
                    Lookup::Unavailable
                } else {
                    Lookup::Missing
                }
            }
            Self::AddonMedia(root) => {
                if client && !key.starts_with("interface/addons/") {
                    return Lookup::Missing;
                }
                for candidate in std::iter::once(name.to_owned())
                    .chain(["tga", "blp", "png"].iter().map(|e| format!("{name}.{e}")))
                {
                    if let Ok(path) = crate::fonts::resolve(std::slice::from_ref(root), &candidate)
                    {
                        use std::io::Read;
                        if let Ok(file) = std::fs::File::open(path)
                            && file.metadata().is_ok_and(|m| m.len() <= 16 * 1024 * 1024)
                        {
                            let mut bytes = Vec::new();
                            if file
                                .take(16 * 1024 * 1024 + 1)
                                .read_to_end(&mut bytes)
                                .is_ok()
                                && bytes.len() <= 16 * 1024 * 1024
                            {
                                return Lookup::Found(bytes.into());
                            }
                        }
                    }
                }
                Lookup::Missing
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn qualified_media_uses_the_selected_addon_root() {
        let root =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../selu-sim/tests/fixtures/rendering");
        let mut resolver = Resolver::default();
        resolver.add_addon(root);
        assert!(matches!(
            resolver.lookup("Interface/AddOns/rendering/checker"),
            Lookup::Found(_)
        ));
        assert!(matches!(
            resolver.lookup("Interface/AddOns/other/checker"),
            Lookup::Missing
        ));
        assert!(matches!(
            resolver.lookup("Interface/AddOns/rendering/../checker"),
            Lookup::Missing
        ));
    }
    #[test]
    fn open_client_is_lazy_until_first_client_asset_lookup() {
        let root = std::env::temp_dir().join(format!("selu-lazy-assets-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let build_key = "11223344556677889900aabbccddeeff";
        std::fs::create_dir_all(root.join("Data/config/11/22")).unwrap();
        std::fs::write(
            root.join(".build.info"),
            format!("Product!STRING:0|Version!STRING:0|Build Key!HEX:16|Active!DEC:1\nwow|12.0.0.1|{build_key}|1\n"),
        )
        .unwrap();
        std::fs::write(
            root.join("Data/config/11/22").join(build_key),
            "root = aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\nencoding = bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb cccccccccccccccccccccccccccccccc\n",
        )
        .unwrap();
        let mut r = Resolver::default();
        // Succeeds immediately without Data/data or .idx files present!
        r.open_client(&root, "wow").unwrap();
        assert!(r.open_client(&root, "wowf").is_err());
        // Addon-local lookups never trigger CASC opening.
        let addon =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../selu-sim/tests/fixtures/rendering");
        r.add_addon(addon);
        assert!(matches!(
            r.lookup("Interface/AddOns/rendering/checker"),
            Lookup::Found(_)
        ));
        // Only an actual client storage access triggers opening (which fails cleanly here because Data/data is absent).
        assert!(r.client_storage().is_none());
        let _ = std::fs::remove_dir_all(&root);
    }
    #[test]
    fn offline_and_invalid_paths() {
        let r = Resolver::default();
        assert!(matches!(
            r.lookup("Interface/Buttons/WHITE8X8"),
            Lookup::Unavailable
        ));
        assert!(matches!(
            r.lookup("Fonts/FRIZQT__.TTF"),
            Lookup::Unavailable
        ));
        assert!(matches!(r.lookup("Interface/../WTF/file"), Lookup::Missing));
        assert!(matches!(r.lookup("WTF/Config.wtf"), Lookup::Missing));
    }
    #[test]
    #[ignore = "needs a local Forever install: SELU_WOW_CLIENT=<game folder>"]
    fn client_assets() {
        let mut r = Resolver::default();
        r.open_client(
            &std::path::PathBuf::from(
                std::env::var("SELU_WOW_CLIENT").expect("set SELU_WOW_CLIENT to the game folder"),
            ),
            "wowf",
        )
        .unwrap();
        for path in [
            "Fonts/FRIZQT__.TTF",
            "Fonts/ARIALN.TTF",
            "Interface/Buttons/WHITE8X8",
        ] {
            assert!(matches!(r.lookup(path), Lookup::Found(_)), "{path}");
        }
        assert!(matches!(
            r.lookup("Interface/RennersAddons/ProbeMissingTexture"),
            Lookup::Missing
        ));
        use ab_glyph::Font;
        let mut fonts = crate::fonts::FontBook::default();
        fonts
            .open_client(
                &std::path::PathBuf::from(
                    std::env::var("SELU_WOW_CLIENT")
                        .expect("set SELU_WOW_CLIENT to the game folder"),
                ),
                "wowf",
            )
            .unwrap();
        let face = fonts.face("Fonts/FRIZQT__.TTF");
        let fallback = crate::fonts::fallback();
        assert_ne!(
            face.h_advance_unscaled(face.glyph_id('W')),
            fallback.h_advance_unscaled(fallback.glyph_id('W'))
        );
        let a = r.atlas("UI-Character-Info-Title").unwrap();
        assert_eq!((a.width, a.height), (196.0, 40.0));
        assert!(matches!(
            r.lookup(&a.file_data_id.to_string()),
            Lookup::Found(_)
        ));
    }
}
