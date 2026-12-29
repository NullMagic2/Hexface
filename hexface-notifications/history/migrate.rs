//! Stage an Xfce key file and commit rows together with a replay marker.
//! A restart after COMMIT can safely complete the archive step.
use super::*;

pub(super) fn zone() -> String {
    std::env::var("TZ")
        .ok()
        .filter(|s| !s.is_empty() && s.len() < 256)
        .or_else(|| {
            fs::read_link("/etc/localtime")
                .ok()?
                .to_str()?
                .split_once("zoneinfo/")
                .map(|(_, z)| z.to_owned())
        })
        .unwrap_or_else(|| "UTC".into())
}

fn timestamp(db: &Db, key: &str) -> Result<(i64, String)> {
    let (date, time) = key.split_once(['T', ' ']).ok_or("missing time")?;
    let split = time.find(['Z', '+', '-']).unwrap_or(time.len());
    let (local, offset) = time.split_at(split);
    let (clock, fraction) = local.split_once(['.', ',']).unwrap_or((local, ""));
    if date.len() != 10 || clock.len() != 8 || !fraction.bytes().all(|b| b.is_ascii_digit()) {
        return Err("invalid legacy timestamp".into());
    }
    let micros = format!("{:0<6}", fraction.chars().take(6).collect::<String>()).parse::<i64>()?;
    let offset = if offset.len() == 5 && offset.is_ascii() {
        format!("{}:{}", &offset[..3], &offset[3..])
    } else {
        offset.into()
    };
    let tz = match offset.as_str() {
        "" => zone(),
        "Z" => "UTC".into(),
        s => s.into(),
    };
    let value = format!("{date}T{clock}{offset}");
    let mut stamp=db.prepare("SELECT unixepoch(?1, CASE WHEN ?2='' THEN 'utc' ELSE '+0 seconds' END) WHERE date(?3,'+0 days')=?3 AND time(?4,'+0 seconds')=?4 AND unixepoch(?1) IS NOT NULL",&[Text(&value),Text(&offset),Text(date),Text(clock)])?;
    if !stamp.next()? {
        return Err("invalid legacy timestamp".into());
    }
    Ok((stamp.int(0)? * 1_000_000 + micros, tz))
}

fn unescape(value: &str) -> String {
    let mut s = String::new();
    let mut chars = value.chars();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            s.push(ch);
            continue;
        }
        match chars.next() {
            Some('n') => s.push('\n'),
            Some('t') => s.push('\t'),
            Some('r') => s.push('\r'),
            Some('s') => s.push(' '),
            Some('\\') => s.push('\\'),
            Some(c) => {
                s.push('\\');
                s.push(c)
            }
            None => s.push('\\'),
        }
    }
    s
}

fn import(db: &Db, bytes: &[u8]) -> Result<()> {
    let hash = icons::digest(bytes)?;
    db.run(
        "CREATE TABLE IF NOT EXISTS hexface_imports(digest TEXT PRIMARY KEY) STRICT",
        &[],
    )?;
    if !db.run(
        "INSERT OR IGNORE INTO hexface_imports VALUES(?)",
        &[Text(&hash)],
    )? {
        return Ok(());
    }
    let data = std::str::from_utf8(bytes)?;
    let mut count = 0;
    let mut key = None;
    let mut props = BTreeMap::new();
    for line in data.lines().chain(["[]"]) {
        let line = line.trim_start();
        if let Some(next) = line
            .strip_prefix('[')
            .and_then(|v| v.trim_end().strip_suffix(']'))
        {
            if let Some((time, tz)) = key.take() {
                let mut actions = Vec::new();
                for i in 0..notice::MAX_ACTION_WORDS / 2 {
                    let (Some(id), Some(label)) = (
                        props.remove(&format!("action-id-{i}")),
                        props.remove(&format!("action-label-{i}")),
                    ) else {
                        break;
                    };
                    actions.push((id, label));
                }
                let mut take = |key: &str| props.remove(key).unwrap_or_else(String::new);
                let entry = Entry {
                    time,
                    tz,
                    app: take("app_name"),
                    icon: take("app_icon"),
                    summary: take("summary"),
                    body: take("body"),
                    actions,
                    timeout: take("expire-timeout").parse().unwrap_or(0),
                    read: true,
                };
                entry.insert(db, "")?;
                count += 1;
            }
            props.clear();
            key = timestamp(db, next).ok();
        } else if key.is_some() && !line.starts_with(['#', ';']) {
            if let Some((name, value)) = line.split_once('=') {
                if value.len() <= notice::MAX_TEXT && !value.contains('\0') {
                    props.insert(name.trim().to_owned(), unescape(value.trim_start()));
                }
            }
        }
    }
    if count == 0 && !data.trim().is_empty() {
        return Err("no readable legacy rows".into());
    }
    Ok(())
}

pub(super) fn run(root: &Path, db: &Db) -> Result<()> {
    let staged = root.join("log.migrating");
    let original = root.join("log");
    for _ in 0..2 {
        if !staged.try_exists()? {
            if !original.try_exists()? {
                break;
            }
            if !original.symlink_metadata()?.is_file() || staged.is_symlink() {
                return Err("unexpected legacy entry".into());
            }
            fs::rename(&original, &staged)?;
        }
        let meta = staged.symlink_metadata()?;
        if !meta.is_file() || meta.len() > 32 * 1024 * 1024 {
            return Err("invalid legacy history file".into());
        }
        let bytes = fs::read(&staged)?;
        db.atomic(|| import(db, &bytes))?;
        let mut archive = root.join("log.old.safe-to-delete");
        if archive.try_exists()? || archive.is_symlink() {
            archive = root.join(format!("log.old.safe-to-delete.{}", icons::digest(&bytes)?));
            if archive.try_exists()? || archive.is_symlink() {
                return Ok(());
            }
        }
        fs::rename(&staged, archive)?;
    }
    Ok(())
}
