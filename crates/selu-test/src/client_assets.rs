use serde::{Deserialize, Serialize};
use std::path::PathBuf;
#[derive(Default, Deserialize)]
#[serde(default)]
struct Settings {
    disable_client_assets: bool,
    client_install: Option<PathBuf>,
    extra_roots: Vec<PathBuf>,
    default_ui_source: Option<PathBuf>,
    core_ui_addons: Option<Vec<String>>,
}
fn settings() -> Settings {
    std::env::var_os("APPDATA")
        .and_then(|p| std::fs::read_to_string(PathBuf::from(p).join("Selu/studio.toml")).ok())
        .and_then(|s| toml::from_str(&s).ok())
        .unwrap_or_default()
}

/// A Blizzard UI source folder and, for Core, the addon roots to load.
pub type UiSource = (PathBuf, Option<Vec<String>>);

fn has_active_product(root: &std::path::Path, product: &str) -> bool {
    std::fs::read_to_string(root.join(".build.info"))
        .ok()
        .and_then(|s| selu_gamedata::parse_build_info(&s).ok())
        .is_some_and(|builds| builds.iter().any(|b| b.active && b.product == product))
}

fn has_build_info(root: &std::path::Path) -> bool {
    std::fs::read_to_string(root.join(".build.info"))
        .ok()
        .and_then(|s| selu_gamedata::parse_build_info(&s).ok())
        .is_some_and(|builds| builds.iter().any(|b| b.active))
}

fn discovered_roots(settings: &Settings) -> Vec<PathBuf> {
    let mut roots = selu_gamedata::discovery::registry_roots();
    roots.extend(selu_gamedata::discovery::common_roots());
    roots.extend(settings.extra_roots.iter().cloned());
    roots
}

fn pick_install_root(
    roots: &[PathBuf],
    product: &str,
    allow_sibling_fallback: bool,
) -> Option<PathBuf> {
    if let Some(found) = roots.iter().find(|r| has_active_product(r, product)) {
        return Some(found.clone());
    }
    if allow_sibling_fallback {
        return roots.iter().find(|r| has_build_info(r)).cloned();
    }
    None
}

/// Where Blizzard's UI for `target` is read, and the Core roots, using the
/// same lookup and Studio settings as Studio (with `SELU_UI_SOURCE` overriding
/// `settings.default_ui_source`). `Err` explains why there is none.
pub fn ui_source(options: &crate::RunOptions, target: &str) -> Result<Option<UiSource>, String> {
    if options.ui == crate::TestUi::None {
        return Ok(None);
    }
    let settings = settings();
    let env_ui_source = std::env::var_os("SELU_UI_SOURCE")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    let install = resolve(options, target);
    ui_source_with(options.ui, settings, env_ui_source, install, target)
}

fn ui_source_with(
    ui: crate::TestUi,
    settings: Settings,
    env_ui_source: Option<PathBuf>,
    install: Option<PathBuf>,
    target: &str,
) -> Result<Option<UiSource>, String> {
    let configured = env_ui_source.or(settings.default_ui_source);
    let (source, skipped) =
        selu_sim::ui_source::ui_source(configured.as_deref(), install.as_deref(), target);
    let Some(source) = source else {
        return Err(skipped.unwrap_or_else(|| "no Blizzard UI source".into()));
    };
    let roots = (ui == crate::TestUi::Core).then(|| {
        settings.core_ui_addons.unwrap_or_else(|| {
            selu_sim::loader::CORE_UI_ADDONS
                .iter()
                .map(|s| (*s).to_string())
                .collect()
        })
    });
    Ok(Some((source, roots)))
}
/// The installed client a build reads game files from: the Studio setting,
/// else the first discovered installation with this product, falling back to
/// the first discovered installation with a readable `.build.info` (for sibling
/// global-string borrowing). Off when client assets are disabled or
/// `SELU_NO_CLIENT` is set.
pub fn build_install(target: &str) -> Option<PathBuf> {
    if std::env::var_os("SELU_NO_CLIENT").is_some() {
        return None;
    }
    let settings = settings();
    if settings.disable_client_assets {
        return None;
    }
    if let Some(root) = settings.client_install {
        return Some(root);
    }
    let product = selu_manifest::product(target.split('@').next()?);
    let roots = discovered_roots(&settings);
    pick_install_root(&roots, product, true)
}

/// Blizzard's global strings (`DPS_TEMPLATE`, `ITEM_MOD_STAMINA_SHORT`...)
/// as typed string globals, named by the user's installed client at build
/// time (owner, 2026-11-13). Nothing is written to the project; names the
/// game data already declares keep their declaration. Returns a note for
/// the build output.
pub fn add_global_strings(manifest: &mut selu_manifest::Manifest) -> Option<String> {
    let product = selu_manifest::product(&manifest.flavour).to_string();
    let root = build_install(&product)?;
    let installed = selu_sim::interface_text::installed_names(&root, &product)?;
    Some(apply_installed_names(manifest, &product, installed))
}

fn apply_installed_names(
    manifest: &mut selu_manifest::Manifest,
    product: &str,
    installed: selu_sim::interface_text::InstalledNames,
) -> String {
    // Own names exist on this client; borrowed ones may not (`string?`).
    let ty = if installed.borrowed_from.is_some() {
        "string?"
    } else {
        "string"
    };
    let known: std::collections::HashSet<String> =
        manifest.globals.iter().map(|g| g.name.clone()).collect();
    let mut added = 0;
    for name in installed.names {
        if known.contains(&name) || manifest.function(&name).is_some() {
            continue;
        }
        manifest.globals.push(selu_manifest::GlobalEntry {
            value: None,
            templates: Vec::new(),
            ty: Some(ty.into()),
            name,
            evidence: selu_manifest::Evidence::Verified,
        });
        added += 1;
    }
    match installed.borrowed_from {
        None => format!(
            "global strings: {added} names from the installed {product} {}",
            installed.version
        ),
        Some(donor) if installed.version.is_empty() => format!(
            "global strings: {added} names (may be absent: string?) from {donor}; {product} is not installed"
        ),
        Some(donor) => format!(
            "global strings: {added} names (may be absent: string?) from {donor}; the installed {product} {} table is unreadable",
            installed.version
        ),
    }
}
pub fn resolve(options: &crate::RunOptions, target: &str) -> Option<PathBuf> {
    if options.no_client_assets {
        return None;
    }
    let settings = settings();
    if settings.disable_client_assets {
        return None;
    }
    let product = selu_manifest::product(target.split('@').next()?);
    let usable_for_product =
        |root: &PathBuf| !root.join(".build.info").is_file() || has_active_product(root, product);
    if let Some(root) = &options.client_install {
        return usable_for_product(root).then(|| root.clone());
    }
    if let Some(root) = &settings.client_install {
        return usable_for_product(root).then(|| root.clone());
    }
    let roots = discovered_roots(&settings);
    pick_install_root(&roots, product, false)
}

/// An install root with a readable `.build.info` used only to borrow sibling
/// GlobalStrings when `target`'s own product is absent from `.build.info`.
pub fn resolve_text_install(options: &crate::RunOptions, target: &str) -> Option<PathBuf> {
    if options.no_client_assets || std::env::var_os("SELU_NO_CLIENT").is_some() {
        return None;
    }
    let settings = settings();
    if settings.disable_client_assets {
        return None;
    }
    if let Some(root) = &options.client_install {
        return has_build_info(root).then(|| root.clone());
    }
    if let Some(root) = &settings.client_install {
        return has_build_info(root).then(|| root.clone());
    }
    let product = selu_manifest::product(target.split('@').next()?);
    let roots = discovered_roots(&settings);
    pick_install_root(&roots, product, true)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstalledBuildInfo {
    pub product: String,
    pub version: String,
    pub active: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveredInstall {
    pub path: String,
    pub builds: Vec<InstalledBuildInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiSourceStatus {
    pub configured_path: Option<String>,
    pub source: Option<String>,
    pub valid: bool,
    pub branch: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientEnvironment {
    pub disable_client_assets: bool,
    pub no_client_env: bool,
    pub studio_settings_found: bool,
    pub studio_client_install: Option<String>,
    pub installs: Vec<DiscoveredInstall>,
    pub ui_source: UiSourceStatus,
}

fn norm_path_str(p: &std::path::Path) -> String {
    let text = p.to_string_lossy().replace('\\', "/");
    if text.get(..2).is_some_and(|d| d.eq_ignore_ascii_case("D:")) {
        format!("E:{}", &text[2..])
    } else {
        text
    }
}

/// Inspect local WoW installations (`.build.info`) and Blizzard UI source
/// configuration without reading or printing any secrets or decryption keys.
pub fn inspect_environment() -> ClientEnvironment {
    let studio_settings_found = std::env::var_os("APPDATA")
        .map(|p| PathBuf::from(p).join("Selu/studio.toml").is_file())
        .unwrap_or(false);
    let settings = settings();
    let no_client_env = std::env::var_os("SELU_NO_CLIENT").is_some();

    let mut candidate_roots = Vec::new();
    if let Some(root) = &settings.client_install {
        candidate_roots.push(root.clone());
    }
    candidate_roots.extend(discovered_roots(&settings));

    let mut seen = std::collections::BTreeSet::new();
    let mut installs = Vec::new();
    for root in candidate_roots {
        let key = norm_path_str(&root).to_ascii_lowercase();
        if !seen.insert(key) {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(root.join(".build.info")) else {
            continue;
        };
        let Ok(builds) = selu_gamedata::parse_build_info(&text) else {
            continue;
        };
        let active_builds: Vec<InstalledBuildInfo> = builds
            .into_iter()
            .filter(|b| b.active)
            .map(|b| InstalledBuildInfo {
                product: b.product,
                version: b.version,
                active: b.active,
            })
            .collect();
        if !active_builds.is_empty() {
            installs.push(DiscoveredInstall {
                path: norm_path_str(&root),
                builds: active_builds,
            });
        }
    }

    let env_ui_source = std::env::var_os("SELU_UI_SOURCE")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    let (ui_path, ui_origin) = match (env_ui_source, settings.default_ui_source.clone()) {
        (Some(p), _) => (Some(p), Some("SELU_UI_SOURCE".to_string())),
        (None, Some(p)) => (Some(p), Some("studio.toml".to_string())),
        (None, None) => (None, None),
    };
    let ui_valid = ui_path
        .as_ref()
        .is_some_and(|p| p.join("Interface/ui-toc-list.txt").is_file());
    let ui_branch = ui_path
        .as_ref()
        .and_then(|p| selu_sim::ui_source::checkout_branch(p));

    ClientEnvironment {
        disable_client_assets: settings.disable_client_assets,
        no_client_env,
        studio_settings_found,
        studio_client_install: settings.client_install.as_deref().map(norm_path_str),
        installs,
        ui_source: UiSourceStatus {
            configured_path: ui_path.as_deref().map(norm_path_str),
            source: ui_origin,
            valid: ui_valid,
            branch: ui_branch,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_install_falls_back_to_sibling_root_and_marks_borrowed_names_optional() {
        let root = std::env::temp_dir().join(format!("selu-client-assets-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let empty = root.join("empty");
        let sibling = root.join("sibling");
        std::fs::create_dir_all(&empty).unwrap();
        std::fs::create_dir_all(&sibling).unwrap();
        std::fs::write(
            sibling.join(".build.info"),
            "Branch!STRING:0|Active!DEC:1|Build Key!HEX:16|Version!STRING:0|Product!STRING:0\n\
             us|1|00000000000000000000000000000001|1.15.9.70576|wow_classic_era\n",
        )
        .unwrap();

        let roots = vec![empty, sibling.clone()];
        // Strict lookup for CASC returns None when product is absent; fallback finds sibling root.
        assert_eq!(pick_install_root(&roots, "wowf", false), None);
        assert_eq!(pick_install_root(&roots, "wowf", true), Some(sibling));

        let mut manifest: selu_manifest::Manifest = serde_json::from_value(serde_json::json!({
            "flavour": "wowf",
            "build": { "major": 1, "minor": 60, "patch": 1, "build": 70790 },
            "interface": 16001
        }))
        .unwrap();
        let note = apply_installed_names(
            &mut manifest,
            "wowf",
            selu_sim::interface_text::InstalledNames {
                version: String::new(),
                names: vec!["SELF_WRITTEN_GLOBAL_STRING".into()],
                borrowed_from: Some("wow_classic_era 1.15.9.70576".into()),
            },
        );
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(
            note,
            "global strings: 1 names (may be absent: string?) from wow_classic_era 1.15.9.70576; wowf is not installed"
        );
        let entry = manifest
            .globals
            .iter()
            .find(|g| g.name == "SELF_WRITTEN_GLOBAL_STRING")
            .unwrap();
        assert_eq!(entry.ty.as_deref(), Some("string?"));
    }

    #[test]
    fn env_ui_source_overrides_settings_and_enforces_branch_check() {
        let root = std::env::temp_dir().join(format!("selu-env-ui-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let env_checkout = root.join("env");
        let settings_checkout = root.join("settings");
        for (dir, branch) in [(&env_checkout, "forever"), (&settings_checkout, "live")] {
            std::fs::create_dir_all(dir.join("Interface")).unwrap();
            std::fs::create_dir_all(dir.join(".git")).unwrap();
            std::fs::write(dir.join("Interface/ui-toc-list.txt"), "").unwrap();
            std::fs::write(dir.join(".git/HEAD"), format!("ref: refs/heads/{branch}\n")).unwrap();
        }
        let settings = Settings {
            default_ui_source: Some(settings_checkout.clone()),
            ..Default::default()
        };
        let picked = ui_source_with(
            crate::TestUi::Core,
            settings,
            Some(env_checkout.clone()),
            None,
            "wowf@1.60.1.70790",
        )
        .unwrap()
        .unwrap();
        assert_eq!(picked.0, env_checkout);

        // Wrong branch in SELU_UI_SOURCE is still rejected (never falls back to wrong branch).
        std::fs::write(env_checkout.join(".git/HEAD"), "ref: refs/heads/live\n").unwrap();
        let err = ui_source_with(
            crate::TestUi::Core,
            Settings::default(),
            Some(env_checkout),
            None,
            "wowf@1.60.1.70790",
        )
        .unwrap_err();
        let _ = std::fs::remove_dir_all(&root);
        assert!(
            err.contains("on branch live") && err.contains("needs forever"),
            "{err}"
        );
    }
}
