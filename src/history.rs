use objc2::encode::Encoding;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::AnyThread;
use objc2_foundation::{
    ns_string, NSData, NSDataWritingOptions, NSDate, NSDateFormatter, NSDictionary, NSFileManager,
    NSISO8601DateFormatter, NSJSONReadingOptions, NSJSONSerialization, NSJSONWritingOptions,
    NSMutableDictionary, NSNull, NSNumber, NSSearchPathDirectory, NSSearchPathDomainMask, NSString,
    NSTimeZone, NSURL, NSUUID,
};
use sotto::core::next_chunk;
use std::collections::HashSet;
use std::fs::{self, File};
use std::io;
use std::os::unix::fs::{FileExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

#[derive(Debug)]
pub struct Entry {
    pub path: PathBuf,
    pub id: String,
    pub created_at: f64,
    pub duration: f64,
    pub model: String,
    pub text: Option<String>,
    pub confidence: Option<f64>,
    pub processing_time: Option<f64>,
    pub error: Option<String>,
    pub unfinished: bool,
    claim: Option<File>,
}

impl Entry {
    fn unfinished(path: PathBuf, id: String, created_at: f64) -> Self {
        Self {
            path,
            id,
            created_at,
            duration: 0.0,
            model: String::new(),
            text: None,
            confidence: None,
            processing_time: None,
            error: None,
            unfinished: true,
            claim: None,
        }
    }

    pub fn claimed(&self) -> bool {
        self.claim.is_some()
    }

    pub fn create_wave<T>(
        &mut self,
        open: impl FnOnce(&Path) -> Result<T, String>,
    ) -> Result<T, String> {
        // AVAudioFile can replace an existing file. Publish its actual inode only
        // after locking it, and never replace an existing recording.
        let staging = self
            .path
            .with_file_name(format!(".sotto-opening-{}.wav", self.id));
        let result = open(&staging).and_then(|writer| {
            let file = claim(&staging).map_err(|e| format!("Cannot claim recording: {e}"))?;
            fs::hard_link(&staging, &self.path)
                .map_err(|e| format!("Cannot create recording: {e}"))?;
            self.claim = Some(file);
            Ok(writer)
        });
        if let Err(e) = fs::remove_file(&staging) {
            if e.kind() != io::ErrorKind::NotFound {
                return Err(format!("Cannot remove temporary recording: {e}"));
            }
        }
        result
    }

    pub fn repair(&self) -> Result<(), String> {
        let file = self.claim.as_ref().ok_or("Recording is not claimed.")?;
        repair_file(&self.path, file).map_err(|e| format!("{}: {e}", self.path.display()))
    }
}

fn claim(path: &Path) -> io::Result<File> {
    let file = File::open(path)?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(fs::TryLockError::WouldBlock) => Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            "Recording is in use.",
        )),
        Err(fs::TryLockError::Error(e)) => Err(e),
    }
}

pub(crate) fn support_directory() -> Result<PathBuf, String> {
    if let Some(root) = std::env::var_os("SOTTO_TEST_HOME") {
        return std::path::absolute(root).map_err(|e| format!("SOTTO_TEST_HOME: {e}"));
    }
    static SUPPORT: OnceLock<PathBuf> = OnceLock::new();
    if let Some(root) = SUPPORT.get() {
        return Ok(root.clone());
    }
    let root = NSFileManager::defaultManager()
        .URLsForDirectory_inDomains(
            NSSearchPathDirectory::ApplicationSupportDirectory,
            NSSearchPathDomainMask::UserDomainMask,
        )
        .firstObject()
        .and_then(|url| url.to_file_path())
        .map(|path| path.join("Sotto"))
        .ok_or_else(|| "Application Support is unavailable".to_owned())?;
    Ok(SUPPORT.get_or_init(|| root).clone())
}

pub fn directory() -> Result<PathBuf, String> {
    let root = support_directory()?.join("History");
    fs::create_dir_all(&root).map_err(|e| format!("History: {e}"))?;
    Ok(root)
}

thread_local! {
    static DAY: Retained<NSDateFormatter> = {
        let format = NSDateFormatter::new();
        format.setDateFormat(Some(ns_string!("yyyy-MM-dd")));
        format.setTimeZone(Some(&NSTimeZone::localTimeZone()));
        format
    };
    static ISO: Retained<NSISO8601DateFormatter> = NSISO8601DateFormatter::new();
}

pub(crate) fn warm_up() {
    let _ = DAY.with(|format| format.stringFromDate(&NSDate::date()));
}

pub fn new_recording() -> Result<Entry, String> {
    recording_in(&support_directory()?.join("History")).map_err(|e| format!("History: {e}"))
}

fn recording_in(root: &Path) -> io::Result<Entry> {
    let date = NSDate::date();
    let day = root.join(DAY.with(|format| format.stringFromDate(&date).to_string()));
    fs::create_dir_all(&day)?;
    let id = NSUUID::UUID().UUIDString().to_string();
    let path = day.join(&id).with_extension("wav");
    Ok(Entry::unfinished(path, id, date.timeIntervalSince1970()))
}

fn string(value: &AnyObject) -> Option<String> {
    Some(value.downcast_ref::<NSString>()?.to_string())
}

fn number(value: &AnyObject) -> Option<f64> {
    let value = value.downcast_ref::<NSNumber>()?;
    // NSJSONSerialization also boxes JSON booleans as NSNumber.
    if matches!(value.encoding(), Encoding::Char | Encoding::UChar) {
        return None;
    }
    let x = value.as_f64();
    x.is_finite().then_some(x)
}

// Missing and null are valid for Swift's optional fields; a wrong type is not.
fn optional<T>(
    dict: &NSDictionary,
    key: &NSString,
    parse: fn(&AnyObject) -> Option<T>,
) -> Option<Option<T>> {
    match dict.objectForKey(key) {
        None => Some(None),
        Some(value) if value.downcast_ref::<NSNull>().is_some() => Some(None),
        Some(value) => parse(&value).map(Some),
    }
}

fn decode(bytes: Vec<u8>, path: &Path) -> Option<Entry> {
    let object = NSJSONSerialization::JSONObjectWithData_options_error(
        &NSData::from_vec(bytes),
        NSJSONReadingOptions::empty(),
    )
    .ok()?;
    let dict = object.downcast_ref::<NSDictionary>()?;
    let id = dict.objectForKey(ns_string!("id"))?;
    let uuid = NSUUID::initWithUUIDString(NSUUID::alloc(), id.downcast_ref()?)?;
    let date = dict.objectForKey(ns_string!("createdAt"))?;
    let created = ISO.with(|format| format.dateFromString(date.downcast_ref()?))?;
    let confidence = optional(dict, ns_string!("confidence"), number)?;
    if confidence.is_some_and(|x| !(x as f32).is_finite()) {
        return None;
    }
    Some(Entry {
        path: path.to_owned(),
        id: uuid.UUIDString().to_string(),
        created_at: created.timeIntervalSince1970(),
        duration: number(dict.objectForKey(ns_string!("duration")).as_deref()?)?,
        model: string(dict.objectForKey(ns_string!("model")).as_deref()?)?,
        text: optional(dict, ns_string!("text"), string)?,
        confidence,
        processing_time: optional(dict, ns_string!("processingTime"), number)?,
        error: optional(dict, ns_string!("error"), string)?,
        unfinished: false,
        claim: None,
    })
}

fn encode(entry: &Entry) -> Result<Retained<NSData>, String> {
    if !entry.created_at.is_finite()
        || !entry.duration.is_finite()
        || entry.confidence.is_some_and(|x| !(x as f32).is_finite())
        || entry.processing_time.is_some_and(|x| !x.is_finite())
    {
        return Err("History: invalid numeric field".into());
    }
    let uuid = NSUUID::initWithUUIDString(NSUUID::alloc(), &NSString::from_str(&entry.id))
        .ok_or("History: invalid UUID")?;
    let date = NSDate::dateWithTimeIntervalSince1970(entry.created_at);
    let dict = NSMutableDictionary::<NSString, AnyObject>::new();
    dict.insert(ns_string!("id"), &uuid.UUIDString());
    dict.insert(
        ns_string!("createdAt"),
        &ISO.with(|format| format.stringFromDate(&date)),
    );
    dict.insert(ns_string!("duration"), &NSNumber::new_f64(entry.duration));
    dict.insert(ns_string!("model"), &NSString::from_str(&entry.model));
    if let Some(text) = &entry.text {
        dict.insert(ns_string!("text"), &NSString::from_str(text));
    }
    if let Some(confidence) = entry.confidence {
        dict.insert(ns_string!("confidence"), &NSNumber::new_f64(confidence));
    }
    if let Some(time) = entry.processing_time {
        dict.insert(ns_string!("processingTime"), &NSNumber::new_f64(time));
    }
    if let Some(error) = &entry.error {
        dict.insert(ns_string!("error"), &NSString::from_str(error));
    }
    // All keys and values are strings or finite JSON numbers.
    unsafe {
        NSJSONSerialization::dataWithJSONObject_options_error(
            &dict,
            NSJSONWritingOptions::PrettyPrinted | NSJSONWritingOptions::SortedKeys,
        )
    }
    .map_err(|e| format!("History: {e}"))
}

fn file_url(path: &Path) -> Result<Retained<NSURL>, String> {
    NSURL::from_file_path(path).ok_or_else(|| format!("Invalid path: {}", path.display()))
}

pub fn save(entry: &Entry) -> Result<(), String> {
    if !entry.claimed() {
        return Err("Recording is not claimed.".into());
    }
    let data = encode(entry)?;
    let json = entry.path.with_extension("json");
    match fs::read(&json) {
        Ok(bytes) => {
            if decode(bytes, &entry.path).is_none() {
                // Keep the damaged inode before atomic replacement of the Swift sidecar.
                let backup =
                    json.with_added_extension(format!("damaged-{}", NSUUID::UUID().UUIDString()));
                fs::hard_link(&json, backup)
                    .map_err(|e| format!("Cannot preserve metadata: {e}"))?;
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => (),
        Err(e) => return Err(format!("Cannot read metadata: {e}")),
    }
    let url = file_url(&json)?;
    data.writeToURL_options_error(&url, NSDataWritingOptions::Atomic)
        .map_err(|e| format!("Cannot save metadata: {e}"))
}

fn unfinished(path: PathBuf, file: &File) -> io::Result<Entry> {
    let created = file.metadata()?.created()?;
    let timestamp = match created.duration_since(std::time::UNIX_EPOCH) {
        Ok(d) => d.as_secs_f64(),
        Err(e) => -e.duration().as_secs_f64(),
    };
    let uuid = path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .and_then(|stem| NSUUID::initWithUUIDString(NSUUID::alloc(), &NSString::from_str(stem)))
        .unwrap_or_else(NSUUID::UUID);
    Ok(Entry::unfinished(
        path,
        uuid.UUIDString().to_string(),
        timestamp,
    ))
}

pub fn lookup(path: PathBuf) -> Result<Entry, String> {
    let file = claim(&path).map_err(|e| format!("Cannot claim recording: {e}"))?;
    let record = match fs::read(path.with_extension("json")) {
        Ok(bytes) => decode(bytes, &path),
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => return Err(format!("Cannot read metadata: {e}")),
    };
    let mut entry = match record {
        Some(record) => record,
        None => unfinished(path, &file).map_err(|e| format!("History: {e}"))?,
    };
    entry.claim = Some(file);
    Ok(entry)
}

pub fn list() -> Result<Vec<Entry>, String> {
    list_in(directory()?).map_err(|e| format!("History: {e}"))
}

fn list_in(root: PathBuf) -> io::Result<Vec<Entry>> {
    let mut folders = vec![root];
    let mut wavs = HashSet::new();
    let mut entries = Vec::new();
    while let Some(dir) = folders.pop() {
        for item in fs::read_dir(dir)? {
            let item = item?;
            let ty = item.file_type()?;
            let path = item.path();
            if ty.is_dir() {
                folders.push(path);
            } else if ty.is_file() {
                match path.extension().and_then(|ext| ext.to_str()) {
                    Some("wav")
                        if !path
                            .file_name()
                            .unwrap()
                            .as_encoded_bytes()
                            .starts_with(b".sotto-opening-") =>
                    {
                        wavs.insert(path);
                    }
                    Some("json") => {
                        if let Some(record) = decode(fs::read(&path)?, &path.with_extension("wav"))
                        {
                            entries.push(record);
                        } else {
                            eprintln!("Sotto: damaged metadata: {}", path.display());
                        }
                    }
                    _ => (),
                }
            }
        }
    }
    for entry in &entries {
        wavs.remove(&entry.path);
    }
    for path in wavs {
        match claim(&path) {
            Ok(file) => entries.push(unfinished(path, &file)?),
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::NotFound
                ) =>
            {
                ()
            }
            Err(e) => return Err(e),
        }
    }
    entries.sort_unstable_by(|a, b| b.created_at.total_cmp(&a.created_at));
    Ok(entries)
}

pub fn trash(path: &Path) -> Result<(), String> {
    let manager = NSFileManager::defaultManager();
    let json = path.with_extension("json");
    let mut moved = false;
    let mut _claim = None;
    for item in [path, &json] {
        match fs::symlink_metadata(item) {
            Ok(meta) if meta.is_file() => (),
            Ok(_) => return Err(format!("Not a history file: {}", item.display())),
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(format!("History: {e}")),
        }
        if item == path {
            _claim = Some(claim(path).map_err(|e| format!("Cannot move recording to Trash: {e}"))?);
        }
        let url = file_url(item)?;
        manager
            .trashItemAtURL_resultingItemURL_error(&url, None)
            .map_err(|e| format!("Cannot move {} to Trash: {e}", item.display()))?;
        moved = true;
    }
    moved
        .then_some(())
        .ok_or_else(|| "History entry not found".into())
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn chunk(file: &File, offset: u64, len: u64) -> io::Result<([u8; 4], u32, u64)> {
    let start = next_chunk(offset, 0, len).ok_or_else(|| invalid("truncated chunk header"))?;
    let mut bytes = [0; 8];
    file.read_exact_at(&mut bytes, offset)?;
    let name = bytes[..4].try_into().unwrap();
    let size = u32::from_le_bytes(bytes[4..].try_into().unwrap());
    Ok((name, size, start))
}

fn trailing_chunks(file: &File, mut offset: u64, len: u64) -> io::Result<bool> {
    while offset < len {
        if next_chunk(offset, 0, len).is_none() {
            return Ok(false);
        }
        let (name, size, _) = chunk(file, offset, len)?;
        if !name.iter().all(|b| (b' '..=b'~').contains(b)) {
            return Ok(false);
        }
        let Some(end) = next_chunk(offset, size, len) else {
            return Ok(false);
        };
        offset = end;
    }
    Ok(true)
}

pub fn repair(path: &Path) -> Result<File, String> {
    let file = claim(path).map_err(|e| format!("{}: {e}", path.display()))?;
    repair_file(path, &file).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(file)
}

fn repair_file(path: &Path, file: &File) -> io::Result<()> {
    let original = file.metadata()?;
    let len = original.len();
    if len < 12 {
        return Ok(());
    }
    let mut header = [0; 12];
    file.read_exact_at(&mut header, 0)?;
    if &header[..4] != b"RIFF" || &header[8..] != b"WAVE" {
        return Ok(());
    }
    let riff = u32::from_le_bytes(header[4..8].try_into().unwrap());
    let actual = u32::try_from(len - 8).map_err(|_| invalid("RIFF exceeds 32-bit size"))?;
    let mut offset = 12;
    let mut has_format = false;
    let data_fix = loop {
        let (name, size, start) = chunk(file, offset, len)?;
        let end = next_chunk(offset, size, len);
        if &name == b"data" {
            if !has_format {
                return Err(invalid("missing WAVE format"));
            }
            if let Some(end) = end {
                if trailing_chunks(file, end, len)? {
                    break None;
                }
                // A finalized take may have LIST, cue or other chunks after its samples.
                // Only an unfinished header justifies interpreting a broken tail as audio.
                if size != 0 && riff != 0 && riff != u32::MAX && u64::from(riff) + 8 != end {
                    return Err(invalid("invalid chunks after WAVE data"));
                }
            } else if size != u32::MAX {
                return Err(invalid("WAVE data outside file"));
            }
            let samples = u32::try_from(len - start).map_err(|_| invalid("WAVE data too large"))?;
            if next_chunk(offset, samples, len) != Some(len) {
                return Err(invalid("missing WAVE padding"));
            }
            break Some((start - 4, samples));
        }
        offset = end.ok_or_else(|| invalid("WAVE chunk outside file"))?;
        if &name == b"fmt " {
            if size < 16 {
                return Err(invalid("truncated WAVE format"));
            }
            has_format = true;
        }
    };
    if data_fix.is_none() && actual == riff {
        return Ok(());
    }
    // Valid and non-WAVE CLI inputs never require write access. Reject replacement
    // or a still-changing file between inspection and opening for repair.
    let writer = File::options().write(true).open(path)?;
    let current = writer.metadata()?;
    if current.dev() != original.dev()
        || current.ino() != original.ino()
        || current.len() != len
        || current.modified()? != original.modified()?
    {
        return Err(invalid("WAVE changed during repair"));
    }
    if let Some((position, size)) = data_fix {
        writer.write_all_at(&size.to_le_bytes(), position)?;
    }
    if riff != actual {
        writer.write_all_at(&actual.to_le_bytes(), 4)?;
    }
    writer.sync_data()
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Self {
            let dir = std::env::temp_dir().join(NSUUID::UUID().UUIDString().to_string());
            fs::create_dir(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).unwrap();
        }
    }

    fn add_chunk(bytes: &mut Vec<u8>, name: &[u8; 4], content: &[u8]) {
        bytes.extend_from_slice(name);
        bytes.extend_from_slice(&(content.len() as u32).to_le_bytes());
        bytes.extend_from_slice(content);
        if content.len() % 2 == 1 {
            bytes.push(0);
        }
    }

    fn wave(samples: &[u8], tail: bool) -> (Vec<u8>, usize) {
        let mut bytes = b"RIFF\0\0\0\0WAVE".to_vec();
        add_chunk(&mut bytes, b"JUNK", &[1, 2, 3]);
        add_chunk(
            &mut bytes,
            b"fmt ",
            &[1, 0, 1, 0, 128, 62, 0, 0, 0, 125, 0, 0, 2, 0, 16, 0],
        );
        let field = bytes.len() + 4;
        add_chunk(&mut bytes, b"data", samples);
        if tail {
            add_chunk(&mut bytes, b"LIST", b"INFO");
            add_chunk(&mut bytes, b"JUNK", &[4]);
        }
        let size = (bytes.len() - 8) as u32;
        bytes[4..8].copy_from_slice(&size.to_le_bytes());
        (bytes, field)
    }

    #[test]
    fn repairs_only_size_fields_past_padded_chunks_and_preserves_silence() {
        let dir = Scratch::new();
        let path = dir.0.join("unfinished.wav");
        for samples in [[0; 8], [0, 1, 2, 3, 4, 5, 6, 7]] {
            let (good, field) = wave(&samples, false);
            let mut broken = good.clone();
            broken[4..8].fill(0);
            broken[field..field + 4].fill(0);
            fs::write(&path, broken).unwrap();
            repair(&path).unwrap();
            assert_eq!(fs::read(&path).unwrap(), good);
            repair(&path).unwrap();
            assert_eq!(fs::read(&path).unwrap(), good);
        }
    }

    #[test]
    fn leaves_trailing_chunks_odd_data_and_other_audio_formats_intact() {
        let dir = Scratch::new();
        let path = dir.0.join("input");
        let (odd, _) = wave(&[0x70, 0x80, 0x90], true);
        let (empty, _) = wave(&[], true);
        for original in [odd, empty, b"FORM\0\0\0\0AIFFdata\0\0\0\0".to_vec()] {
            fs::write(&path, &original).unwrap();
            repair(&path).unwrap();
            assert_eq!(fs::read(&path).unwrap(), original);
        }
    }

    #[test]
    fn refuses_out_of_bounds_offsets_before_writing_even_the_riff_size() {
        let dir = Scratch::new();
        let path = dir.0.join("damaged.wav");
        let (mut damaged, field) = wave(&[1, 2], false);
        damaged[4..8].fill(0);
        for position in [field, 16] {
            damaged[position..position + 4].copy_from_slice(&0xffff_fffeu32.to_le_bytes());
            fs::write(&path, &damaged).unwrap();
            let error = repair_file(&path, &claim(&path).unwrap()).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
            assert!(error.to_string().contains("outside file"));
            assert_eq!(fs::read(&path).unwrap(), damaged);
        }
    }

    #[test]
    fn each_take_rechecks_the_day_directory_before_recording() {
        let root = Scratch::new();
        warm_up();
        let first = recording_in(&root.0).unwrap();
        fs::remove_dir(first.path.parent().unwrap()).unwrap();
        let next = recording_in(&root.0).unwrap();
        assert!(next.path.parent().unwrap().is_dir());
        assert_ne!(first.id, next.id);
        assert!(!next.claimed());
    }

    #[test]
    fn claim_excludes_other_handles_until_finalize_and_releases_on_drop() {
        let root = Scratch::new();
        let mut take = recording_in(&root.0).unwrap();
        let path = take.path.clone();
        let writer = take
            .create_wave(|staging| File::create_new(staging).map_err(|e| e.to_string()))
            .unwrap();
        let (good, _) = wave(&[1, 2, 3, 4], false);
        let mut broken = good.clone();
        broken[4..8].fill(0);
        writer.write_all_at(&broken, 0).unwrap();
        assert!(list_in(root.0.clone()).unwrap().is_empty());
        assert_eq!(
            repair(&path).unwrap_err(),
            format!("{}: Recording is in use.", path.display())
        );
        assert_eq!(
            trash(&path).unwrap_err(),
            "Cannot move recording to Trash: Recording is in use."
        );
        assert_eq!(fs::read(&path).unwrap(), broken);
        drop(writer);
        assert_eq!(
            lookup(path.clone()).unwrap_err(),
            "Cannot claim recording: Recording is in use."
        );
        take.repair().unwrap();
        assert_eq!(fs::read(&path).unwrap(), good);
        take.text = Some("Saved".into());
        save(&take).unwrap();
        assert_eq!(claim(&path).unwrap_err().kind(), io::ErrorKind::WouldBlock);
        drop(take);
        let retry = lookup(path).unwrap();
        assert!(!retry.unfinished);
        assert_eq!(retry.text.as_deref(), Some("Saved"));
    }

    #[test]
    fn corrupt_metadata_does_not_hide_audio_and_survives_recovery_and_retry() {
        let root = Scratch::new();
        let take = recording_in(&root.0).unwrap();
        assert!(!take.path.exists());
        assert_eq!(take.path.file_stem().unwrap(), take.id.as_str());
        let audio = wave(&[0x11; 10], false).0;
        fs::write(&take.path, &audio).unwrap();
        let json = take.path.with_extension("json");
        let broken = b"{\"text\":\"interrupted";
        fs::write(&json, broken).unwrap();
        let mut rows = list_in(root.0.clone()).unwrap();
        assert_eq!(rows.len(), 1);
        let pending = rows.pop().unwrap();
        assert!(pending.unfinished);
        assert_eq!(pending.id, take.id);
        let mut recovered = lookup(pending.path).unwrap();
        assert!(recovered.unfinished);
        assert_eq!(recovered.id, take.id);
        assert_eq!(fs::read(&json).unwrap(), broken);
        recovered.created_at = 1_704_067_200.0;
        recovered.duration = 1.25;
        recovered.model = "Parakeet v2 (English)".into();
        recovered.text = Some("One \"two\" 三".into());
        recovered.confidence = Some(0.875);
        recovered.processing_time = Some(0.25);
        save(&recovered).unwrap();
        let contents = fs::read_to_string(&json).unwrap();
        assert!(contents.contains("\"createdAt\"") && contents.contains("2024-01-01T00:00:00Z"));
        assert!(contents.contains("\"processingTime\"") && !contents.contains("\"error\""));
        let rows = list_in(root.0.clone()).unwrap();
        assert_eq!(rows.len(), 1);
        let row = &rows[0];
        assert!(!row.unfinished);
        assert_eq!(row.id, take.id);
        assert_eq!(row.created_at, recovered.created_at);
        assert_eq!(row.duration, recovered.duration);
        assert_eq!(row.model, recovered.model);
        assert_eq!(row.text, recovered.text);
        assert_eq!(row.confidence, recovered.confidence);
        assert_eq!(row.processing_time, recovered.processing_time);

        recovered.duration = f64::NAN;
        assert_eq!(
            save(&recovered).unwrap_err(),
            "History: invalid numeric field"
        );
        assert_eq!(fs::read_to_string(&json).unwrap(), contents);
        recovered.duration = 0.0;
        recovered.text = None;
        recovered.confidence = None;
        recovered.processing_time = None;
        recovered.error = Some("recognition failed".into());
        save(&recovered).unwrap();
        let retry = list_in(root.0.clone()).unwrap();
        assert_eq!(retry[0].error.as_deref(), Some("recognition failed"));
        assert!(retry[0].text.is_none() && !retry[0].unfinished);
        let backups: Vec<_> = fs::read_dir(json.parent().unwrap())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path != &json && path != &take.path)
            .collect();
        assert_eq!(backups.len(), 1);
        assert_eq!(fs::read(&backups[0]).unwrap(), broken);
        assert_eq!(fs::read(&take.path).unwrap(), audio);
    }

    #[test]
    fn swift_json_only_rows_sort_by_spoken_date_and_invalid_types_leave_wavs_pending() {
        let root = Scratch::new();
        let id = "A413F8DD-A40E-41B9-86CA-6801EA2FC8B4";
        let path = root.0.join(id).with_extension("wav");
        let sidecar = format!(
            r#"{{"id":"{id}","createdAt":"1970-01-01T00:00:00Z","duration":2,"model":"v3","text":null,"error":"no audio"}}"#
        );
        fs::write(path.with_extension("json"), sidecar.as_bytes()).unwrap();
        let other = recording_in(&root.0).unwrap();
        fs::write(&other.path, wave(&[0; 16], false).0).unwrap();
        fs::write(
            other.path.with_extension("json"),
            sidecar.replace("null", "false"),
        )
        .unwrap();
        let rows = list_in(root.0.clone()).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].path, other.path);
        assert!(rows[0].unfinished);
        assert_eq!(rows[1].path, path);
        assert_eq!(rows[1].created_at, 0.0);
        assert_eq!(rows[1].error.as_deref(), Some("no audio"));
        assert!(!rows[1].unfinished && rows[1].text.is_none());
    }
}
