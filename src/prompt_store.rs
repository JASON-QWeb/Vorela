use crate::{
    config,
    prompts::{Knowledge, Profile, Scene, Snapshot},
    state::{App, lock},
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use std::{
    collections::{HashMap, hash_map::DefaultHasher},
    fs,
    hash::{Hash, Hasher},
    io::{ErrorKind, Read, Write},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, SystemTime},
};

const MAX_DOCUMENT_BYTES: usize = 256_000;
const PROFILE_CHANGED: &str = "话术档案已在磁盘上修改，请重新加载后保存";

#[derive(Default, Deserialize)]
pub struct LegacyPrompts {
    persona: Option<String>,
    qa_reference: Option<String>,
    qa_reference_en: Option<String>,
    welcome_phrases: Option<Vec<String>>,
    welcome_phrases_en: Option<Vec<String>>,
}

impl LegacyPrompts {
    pub fn take(settings: &mut serde_json::Value) -> Result<Self> {
        let settings = settings.as_object_mut().context("设置须为 JSON 对象")?;
        let fields = [
            "persona",
            "qa_reference",
            "qa_reference_en",
            "welcome_phrases",
            "welcome_phrases_en",
        ];
        let legacy = fields
            .into_iter()
            .filter_map(|field| settings.remove(field).map(|value| (field.into(), value)))
            .collect();
        Ok(serde_json::from_value(serde_json::Value::Object(legacy))?)
    }

    fn initial(&self, english: bool, avatar_file: Option<&Path>) -> Profile {
        let mut profile = Profile::defaults(english);
        let default_inline = match &profile.knowledge {
            Knowledge::Inline { text } => Some(text.clone()),
            Knowledge::AvatarFile => None,
        };
        if let Some(persona) = &self.persona {
            profile.persona.clone_from(persona);
        }
        let (qa, welcome) = if english {
            (&self.qa_reference_en, &self.welcome_phrases_en)
        } else {
            (&self.qa_reference, &self.welcome_phrases)
        };
        let avatar_text = avatar_file.and_then(|path| read_text(path, 32_000).ok());
        let custom_qa = qa.as_deref().map(str::trim).filter(|text| {
            !text.is_empty()
                && default_inline.as_deref().map(str::trim) != Some(*text)
                && avatar_text.as_deref().map(str::trim) != Some(*text)
        });
        if custom_qa.is_some()
            && let Some(text) = qa
        {
            profile.knowledge = Knowledge::Inline { text: text.clone() };
        } else if avatar_file.is_some() {
            profile.knowledge = Knowledge::AvatarFile;
        } else if let Some(text) = qa {
            profile.knowledge = Knowledge::Inline { text: text.clone() };
        }
        if let Some(welcome) = welcome {
            profile.events.insert(Scene::Ambient, welcome.clone());
        }
        let source = match &profile.knowledge {
            Knowledge::Inline { text } => Some(text.clone()),
            Knowledge::AvatarFile => avatar_text,
        };
        if let Some(source) = source {
            profile.retain_resolved_defaults(&source);
        }
        profile
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct Files {
    profile: Option<(SystemTime, u64, u64)>,
    knowledge: Option<(SystemTime, u64, u64)>,
}

#[derive(Default)]
struct Entry {
    files: Option<Files>,
    active: Option<Arc<Snapshot>>,
    error: Option<String>,
}

#[derive(Serialize)]
pub struct Document {
    path: PathBuf,
    knowledge_path: Option<PathBuf>,
    revision: String,
    active_version: Option<String>,
    error: Option<String>,
    text: String,
}

#[derive(Deserialize)]
pub struct Edit {
    revision: String,
    text: String,
}

pub struct Store {
    root: PathBuf,
    entries: Mutex<HashMap<(String, bool), Entry>>,
}

impl Store {
    pub fn new(dir: &Path, id: &str, legacy: &LegacyPrompts) -> Result<Self> {
        let store = Self {
            root: dir.join("prompts"),
            entries: Mutex::new(HashMap::new()),
        };
        store.prepare(id, Some(legacy))?;
        Ok(store)
    }

    pub fn prepare(&self, id: &str, legacy: Option<&LegacyPrompts>) -> Result<()> {
        fs::create_dir_all(self.root.join(id))?;
        for english in [false, true] {
            let path = self.path(id, english);
            if !path.exists() {
                let profile = match legacy {
                    Some(legacy) => legacy.initial(english, avatar_path(english).as_deref()),
                    None => LegacyPrompts::default().initial(english, None),
                };
                let mut tmp = tempfile::NamedTempFile::new_in(self.root.join(id))?;
                tmp.write_all(serde_json::to_vec_pretty(&profile)?.as_slice())?;
                tmp.as_file().sync_all()?;
                if let Err(error) = tmp.persist_noclobber(&path)
                    && error.error.kind() != ErrorKind::AlreadyExists
                {
                    return Err(error.error.into());
                }
            }
            self.refresh(id, english);
        }
        Ok(())
    }

    pub fn active(&self, id: &str, english: bool) -> Result<Arc<Snapshot>> {
        let entries = lock(&self.entries);
        let entry = entries
            .get(&(id.into(), english))
            .context("话术档案尚未加载")?;
        entry.active.clone().with_context(|| {
            format!(
                "话术档案未生效：{}",
                entry.error.as_deref().unwrap_or("尚未加载")
            )
        })
    }

    pub fn document(&self, id: &str, english: bool) -> Result<Document> {
        self.refresh(id, english);
        let path = self.path(id, english);
        let text = read_document(&path)?;
        let knowledge_path = serde_json::from_str::<Profile>(&text)
            .ok()
            .and_then(|profile| {
                matches!(profile.knowledge, Knowledge::AvatarFile)
                    .then(|| config::qa_file_path(english))
                    .flatten()
            });
        let entries = lock(&self.entries);
        let entry = entries
            .get(&(id.into(), english))
            .context("话术档案尚未加载")?;
        Ok(Document {
            path,
            knowledge_path,
            revision: fingerprint(&text),
            active_version: entry.active.as_ref().map(|active| active.version.clone()),
            error: entry.error.clone(),
            text,
        })
    }

    pub fn save(&self, id: &str, english: bool, edit: Edit) -> Result<Document> {
        let path = self.path(id, english);
        let avatar = config::qa_file_path(english);
        ensure!(edit.text.len() <= MAX_DOCUMENT_BYTES, "话术档案过大");
        {
            let mut entries = lock(&self.entries);
            let current = read_document(&path)?;
            ensure!(fingerprint(&current) == edit.revision, PROFILE_CHANGED);
            compile(&edit.text, english, avatar.as_deref())?;
            if edit.text != current {
                ensure!(
                    replace_unshared_profile(&path, &current, &edit.text)?,
                    "This profile has multiple hard links. Edit {} in place to keep them linked.",
                    path.display()
                );
            }
            entries.entry((id.into(), english)).or_default().files = None;
        }
        self.document(id, english)
    }

    fn path(&self, id: &str, english: bool) -> PathBuf {
        self.root
            .join(id)
            .join(if english { "en.json" } else { "zh.json" })
    }

    fn refresh(&self, id: &str, english: bool) {
        let path = self.path(id, english);
        let avatar = config::qa_file_path(english);
        let mut entries = lock(&self.entries);
        let entry = entries.entry((id.into(), english)).or_default();
        let stamp = files(&path, avatar.as_deref());
        if entry.files == Some(stamp) {
            return;
        }
        entry.files = Some(stamp);
        match load_snapshot(&path, english, avatar.as_deref()) {
            Ok((snapshot, migration_error)) => {
                entry.active = Some(Arc::new(snapshot));
                entry.error = migration_error;
            }
            Err(error) => entry.error = Some(error.to_string()),
        }
    }
}

pub async fn watch(app: App) {
    let mut tick = tokio::time::interval(Duration::from_millis(500));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            _ = app.quit.cancelled() => break,
            _ = tick.tick() => {
                let id = lock(&app.conf).prompt_profile.clone();
                app.prompts.refresh(&id, false);
                app.prompts.refresh(&id, true);
            }
        }
    }
}

fn avatar_path(english: bool) -> Option<PathBuf> {
    config::qa_file_path(english).filter(|path| path.is_file())
}

fn fingerprint(text: &str) -> String {
    let mut state = DefaultHasher::new();
    text.hash(&mut state);
    format!("{:016x}", state.finish())
}

fn files(profile: &Path, avatar: Option<&Path>) -> Files {
    fn stamp(path: &Path) -> Option<(SystemTime, u64, u64)> {
        let meta = fs::metadata(path).ok()?;
        Some((meta.modified().ok()?, meta.len(), meta.ino()))
    }
    Files {
        profile: stamp(profile),
        knowledge: avatar.and_then(stamp),
    }
}

fn read_document(path: &Path) -> Result<String> {
    match read_text(path, MAX_DOCUMENT_BYTES as u64) {
        Ok(text) => Ok(text),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(String::new()),
        Err(error) => Err(error).with_context(|| format!("无法读取 {}", path.display())),
    }
}

fn read_text(path: &Path, limit: u64) -> std::io::Result<String> {
    let mut text = String::new();
    fs::File::open(path)?
        .take(limit + 1)
        .read_to_string(&mut text)?;
    if text.len() as u64 > limit {
        return Err(std::io::Error::new(ErrorKind::InvalidData, "话术文件过大"));
    }
    Ok(text)
}

fn migrate_song_gifts(text: &str) -> Option<String> {
    #[derive(Deserialize)]
    struct EventLines<'a> {
        #[serde(borrow)]
        events: HashMap<Scene, Vec<&'a RawValue>>,
    }

    let events = if text.trim_start().starts_with('[') {
        // Serde also accepts a Profile as a sequence in declaration order.
        let fields: Vec<&RawValue> = serde_json::from_str(text).ok()?;
        serde_json::from_str(fields.get(2)?.get()).ok()?
    } else {
        serde_json::from_str::<EventLines>(text).ok()?.events
    };
    let mut migrated = None;
    for line in events.get(&Scene::SongGifts)?.iter().rev() {
        let raw = line.get();
        if serde_json::from_str::<String>(raw).ok().as_deref() == Some("唱完啦，谢谢大家") {
            // RawValue borrows this exact JSON token. Work backwards to keep offsets valid.
            let start = raw.as_ptr() as usize - text.as_ptr() as usize;
            migrated
                .get_or_insert_with(|| text.to_owned())
                .insert_str(start + raw.len() - 1, "，也谢谢{gifts}");
        }
    }
    migrated
}

fn load_snapshot(
    path: &Path,
    english: bool,
    avatar: Option<&Path>,
) -> Result<(Snapshot, Option<String>)> {
    let text = read_document(path)?;
    let migrated = if english {
        None
    } else {
        migrate_song_gifts(&text)
    };
    let snapshot = compile(migrated.as_deref().unwrap_or(&text), english, avatar)?;
    // Shared files keep their disk text and editor revision; the snapshot uses the correction.
    let error = migrated
        .and_then(|updated| replace_unshared_profile(path, &text, &updated).err())
        .map(|error| error.to_string());
    Ok((snapshot, error))
}

// Returns false for a shared inode: renaming would detach its aliases, and an
// in-place write could leave all of them pointing at a partial document.
fn replace_unshared_profile(path: &Path, original: &str, updated: &str) -> Result<bool> {
    ensure!(updated.len() <= MAX_DOCUMENT_BYTES, "话术档案过大");
    let target = match fs::canonicalize(path) {
        Ok(target) => target,
        Err(error) if error.kind() == ErrorKind::NotFound && original.is_empty() => {
            config::write_temp(path, updated.as_bytes())?.persist_noclobber(path)?;
            return Ok(true);
        }
        Err(error) => return Err(error.into()),
    };
    if fs::metadata(&target)?.nlink() > 1 {
        return Ok(false);
    }
    let temp = config::write_temp(&target, updated.as_bytes())?;
    ensure!(
        fs::canonicalize(path)? == target && read_document(&target)? == original,
        PROFILE_CHANGED
    );
    let metadata = fs::metadata(&target)?;
    ensure!(metadata.nlink() == 1, PROFILE_CHANGED);
    temp.as_file().set_permissions(metadata.permissions())?;
    temp.persist(target)?;
    Ok(true)
}

fn compile(text: &str, english: bool, avatar: Option<&Path>) -> Result<Snapshot> {
    let profile: Profile = serde_json::from_str(text).context("话术档案 JSON 格式无效")?;
    let reference = match &profile.knowledge {
        Knowledge::Inline { text } => text.clone(),
        Knowledge::AvatarFile => {
            let path = avatar.context("找不到角色提示词路径")?;
            let reference =
                read_text(path, 32_000).with_context(|| format!("无法读取 {}", path.display()))?;
            ensure!(
                !reference.trim().is_empty(),
                "角色提示词文件为空：{}",
                path.display()
            );
            reference
        }
    };
    let version = format!("{}-{}", fingerprint(text), fingerprint(&reference));
    profile.compile(&reference, english, version)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};

    #[test]
    fn saved_chinese_song_gifts_migrate_on_load_only_once() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let folder = dir.path().join("prompts/xiaorou");
        fs::create_dir_all(&folder)?;
        let path = folder.join("zh.json");
        let defaults = LegacyPrompts::default().initial(false, None);
        let corrected = serde_json::to_string_pretty(&defaults)?;
        let legacy = corrected.replace("唱完啦，谢谢大家，也谢谢{gifts}", "唱完啦，谢谢大家");
        assert_ne!(legacy, corrected);
        fs::write(&path, legacy)?;

        let open = || Store::new(dir.path(), "xiaorou", &LegacyPrompts::default());
        let store = open()?;
        assert_eq!(
            store.active("xiaorou", false)?.lines(Scene::SongGifts),
            defaults.events[&Scene::SongGifts]
        );
        let document = store.document("xiaorou", false)?;
        assert_eq!(document.text, corrected);
        let stamp = files(&path, None);

        let reloaded = open()?.document("xiaorou", false)?;
        assert_eq!(reloaded.active_version, document.active_version);
        assert_eq!(reloaded.revision, document.revision);
        assert!(files(&path, None) == stamp);
        Ok(())
    }

    #[test]
    fn linked_sequence_profile_migrates_and_keeps_reloading_its_target() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Store::new(dir.path(), "xiaorou", &LegacyPrompts::default())?;
        let path = store.path("xiaorou", false);
        let target = dir.path().join("linked.json");
        let text = r#"["",{"source":"inline","text":""},{"song_gifts":["唱完啦，谢谢大家"]}]"#;
        fs::write(&target, text)?;
        fs::set_permissions(&target, fs::Permissions::from_mode(0o644))?;
        fs::remove_file(&path)?;
        symlink(&target, &path)?;

        let first = store.document("xiaorou", false)?;
        assert!(path.is_symlink());
        assert_eq!(
            first.text,
            text.replace("谢谢大家", "谢谢大家，也谢谢{gifts}")
        );
        assert_eq!(fs::read_to_string(&target)?, first.text);
        assert_eq!(fs::metadata(&target)?.mode() & 0o7777, 0o644);
        fs::write(&target, first.text.replace("唱完啦", "谢谢"))?;
        let second = store.document("xiaorou", false)?;
        assert!(second.error.is_none());
        assert_ne!(first.active_version, second.active_version);

        let edit = Edit {
            revision: second.revision,
            text: first.text.clone(),
        };
        let saved = store.save("xiaorou", false, edit)?;
        assert!(path.is_symlink());
        assert_eq!(fs::read_to_string(&target)?, first.text);
        assert_eq!(saved.revision, first.revision);
        assert_eq!(fs::metadata(&target)?.mode() & 0o7777, 0o644);
        Ok(())
    }

    #[test]
    fn hard_linked_profile_migrates_in_memory_and_reloads_alias_edits() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let folder = dir.path().join("prompts/xiaorou");
        fs::create_dir_all(&folder)?;
        let path = folder.join("zh.json");
        let target = dir.path().join("shared.json");
        let alias = dir.path().join("alias.json");
        let text = r#"["",{"source":"inline","text":""},{"song_gifts":["唱完啦，谢谢大家"]}]"#;
        fs::write(&target, text)?;
        fs::set_permissions(&target, fs::Permissions::from_mode(0o664))?;
        fs::hard_link(&target, &alias)?;
        symlink(&target, &path)?;
        let original = fs::metadata(&alias)?;

        let store = Store::new(dir.path(), "xiaorou", &LegacyPrompts::default())?;
        assert_eq!(
            store.active("xiaorou", false)?.lines(Scene::SongGifts),
            ["唱完啦，谢谢大家，也谢谢{gifts}"]
        );
        let document = store.document("xiaorou", false)?;
        assert!(document.error.is_none());
        assert_eq!(document.text, text);
        assert_eq!(document.revision, fingerprint(text));
        let saved = store.save(
            "xiaorou",
            false,
            Edit {
                revision: document.revision.clone(),
                text: document.text,
            },
        )?;
        assert_eq!(saved.revision, document.revision);
        let custom = text.replace("唱完啦，谢谢大家", "谢谢大家送的{gifts}");
        let edit = Edit {
            revision: saved.revision.clone(),
            text: custom.clone(),
        };
        assert!(
            matches!(store.save("xiaorou", false, edit), Err(e) if e.to_string().contains("multiple hard links"))
        );
        assert!(path.is_symlink());
        for name in [&path, &target, &alias] {
            let meta = fs::metadata(name)?;
            assert_eq!((meta.dev(), meta.ino()), (original.dev(), original.ino()));
            assert_eq!(meta.nlink(), 2);
            assert_eq!(meta.mode() & 0o7777, 0o664);
            assert_eq!(meta.modified()?, original.modified()?);
            assert_eq!(fs::read_to_string(name)?, text);
        }

        fs::write(&alias, &custom)?;
        store.refresh("xiaorou", false);
        assert_eq!(
            store.active("xiaorou", false)?.lines(Scene::SongGifts),
            ["谢谢大家送的{gifts}"]
        );
        let updated = store.document("xiaorou", false)?;
        assert_eq!(updated.text, custom);
        assert_eq!(updated.revision, fingerprint(&custom));
        assert_ne!(saved.active_version, updated.active_version);
        let stale = Edit {
            revision: saved.revision,
            text: saved.text,
        };
        assert!(
            matches!(store.save("xiaorou", false, stale), Err(e) if e.to_string().contains("已在磁盘上修改"))
        );
        Ok(())
    }

    #[test]
    fn song_gifts_migration_preserves_custom_lines_fields_and_english_profiles() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Store::new(dir.path(), "xiaorou", &LegacyPrompts::default())?;
        let text = r#"{
  "persona": "唱完啦，谢谢大家", "knowledge": { "source": "inline", "text": "唱完啦，谢谢大家" },
  "events": {
    "song_gifts": ["唱完啦，谢谢大家！", "唱完啦，谢谢大家", "\u5531完啦，谢谢大家", "谢谢{gifts}"],
    "song_end": ["唱完啦，谢谢大家"]
  },
  "chat_rules": [], "gift_rules": [], "ambient_qa_prefix": "", "gift_instruction": "唱完啦，谢谢大家"
}
"#;
        let zh = store.path("xiaorou", false);
        let en = store.path("xiaorou", true);
        fs::write(&zh, text)?;
        fs::write(&en, text)?;
        let expected = text.replace(
            r#""唱完啦，谢谢大家", "\u5531完啦，谢谢大家""#,
            r#""唱完啦，谢谢大家，也谢谢{gifts}", "\u5531完啦，谢谢大家，也谢谢{gifts}""#,
        );
        assert_eq!(store.document("xiaorou", false)?.text, expected);
        assert_eq!(store.document("xiaorou", true)?.text, text);

        let custom = text.replace("谢谢大家\"", "谢谢大家呀\"");
        fs::write(&zh, &custom)?;
        let stamp = files(&zh, None);
        assert_eq!(store.document("xiaorou", false)?.text, custom);
        assert!(files(&zh, None) == stamp);
        Ok(())
    }

    #[test]
    fn a_valid_legacy_profile_at_the_size_limit_still_works() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Store::new(dir.path(), "xiaorou", &LegacyPrompts::default())?;
        let mut text = r#"{"persona":"","knowledge":{"source":"inline","text":""},"events":{"song_gifts":["唱完啦，谢谢大家"]}}"#.to_owned();
        text.extend(std::iter::repeat_n(' ', MAX_DOCUMENT_BYTES - text.len()));
        fs::write(store.path("xiaorou", false), &text)?;

        let document = store.document("xiaorou", false)?;
        assert_eq!(document.text, text);
        assert_eq!(document.error.as_deref(), Some("话术档案过大"));
        assert_eq!(
            store.active("xiaorou", false)?.lines(Scene::SongGifts),
            ["唱完啦，谢谢大家，也谢谢{gifts}"]
        );
        Ok(())
    }

    #[test]
    fn stale_edits_do_not_overwrite_disk_and_invalid_reload_keeps_valid_profile() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store {
            root: dir.path().into(),
            entries: Mutex::default(),
        };
        store.prepare("xiaorou", None).unwrap();
        let first = store.document("xiaorou", false).unwrap();
        let edited = first.text.clone() + "\n";
        config::atomic(&first.path, edited.as_bytes()).unwrap();
        let stale = Edit {
            revision: first.revision,
            text: first.text,
        };
        let result = store.save("xiaorou", false, stale);
        assert!(matches!(result, Err(error) if error.to_string().contains("已在磁盘上修改")));
        let current = store.document("xiaorou", false).unwrap();
        assert_eq!(current.text, edited);
        assert_ne!(current.active_version, first.active_version);

        config::atomic(&first.path, b"{").unwrap();
        let invalid = store.document("xiaorou", false).unwrap();
        assert!(invalid.error.is_some());
        assert_eq!(invalid.active_version, current.active_version);
    }

    #[test]
    fn editor_can_restore_a_missing_profile_after_reloading() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Store::new(dir.path(), "xiaorou", &LegacyPrompts::default())?;
        let previous = store.document("xiaorou", false)?;
        fs::remove_file(&previous.path)?;
        let missing = store.document("xiaorou", false)?;
        assert!(missing.text.is_empty());
        let edit = Edit {
            revision: missing.revision,
            text: previous.text.clone(),
        };
        let restored = store.save("xiaorou", false, edit)?;
        assert!(restored.error.is_none());
        assert_eq!(restored.revision, previous.revision);
        assert_eq!(fs::read_to_string(restored.path)?, previous.text);
        Ok(())
    }

    #[test]
    fn legacy_migration_preserves_custom_qa_over_avatar_file() {
        let dir = tempfile::tempdir().unwrap();
        let avatar = dir.path().join("xiaorou_knowledge_base.txt");
        fs::write(&avatar, "Q：默认问题\nA：默认回答\n").unwrap();

        let custom = LegacyPrompts {
            qa_reference: Some("Q：我的自定义问题\nA：我的自定义回答".into()),
            ..Default::default()
        };
        let migrated_custom = custom.initial(false, Some(&avatar));
        assert!(matches!(
            migrated_custom.knowledge,
            Knowledge::Inline { ref text } if text.contains("我的自定义回答")
        ));

        let untouched = LegacyPrompts {
            qa_reference: Some("Q：默认问题\nA：默认回答".into()),
            ..Default::default()
        };
        let migrated_default = untouched.initial(false, Some(&avatar));
        assert!(matches!(migrated_default.knowledge, Knowledge::AvatarFile));
    }
}
