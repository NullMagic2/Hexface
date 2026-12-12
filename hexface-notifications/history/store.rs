//! On-disk schema, statement dispatch and transaction boundaries.
use super::*;
use BusValue as B;

const COLUMNS: &str = "id,timestamp,tz_identifier,app_id,app_name,icon_id,summary,body,actions,expire_timeout,is_read";
const ENTRY: &str = "(sxssssssa(ss)ib)";
const ORDER: &str = "timestamp DESC,rowid DESC";
const WIRE_BUDGET: usize = 3 * 1024 * 1024;

pub(super) struct Entry {
    pub time: i64,
    pub tz: String,
    pub app: String,
    pub icon: String,
    pub summary: String,
    pub body: String,
    pub actions: Vec<(String, String)>,
    pub timeout: i32,
    pub read: bool,
}
impl Entry {
    pub fn insert(&self, db: &Db) -> Result<String> {
        let mut actions = Vec::new();
        for (id, label) in &self.actions {
            actions.extend_from_slice(id.as_bytes());
            actions.push(0);
            actions.extend_from_slice(label.as_bytes());
            actions.push(0);
        }
        let sql = format!(
            "INSERT INTO notifications({COLUMNS}) VALUES(lower(hex(randomblob(16))),?,?,?,NULL,?,?,?,?,?,?) RETURNING id"
        );
        let mut add = db.prepare(
            &sql,
            &[
                Int(self.time),
                Text(&self.tz),
                Text(&self.app),
                Text(&self.icon),
                Text(&self.summary),
                Text(&self.body),
                Blob(&actions),
                Int(self.timeout.into()),
                Int(self.read.into()),
            ],
        )?;
        if !add.next()? {
            return Err("notification not inserted".into());
        }
        let id = add.text(0)?;
        add.next()?;
        Ok(id)
    }
}

fn array(kind: &str, values: Vec<B>) -> B {
    B::Array {
        element_signature: kind.into(),
        values,
    }
}

fn tuple(stmt: &sqlite::Statement, budget: &mut usize) -> Result<B> {
    let blob = stmt.bytes(8)?;
    let mut actions = Vec::new();
    let mut pieces = blob.split(|b| *b == 0);
    while let (Some(id), Some(label)) = (pieces.next(), pieces.next()) {
        if actions.len() >= 1024 {
            return Err("too many history actions".into());
        }
        actions.push(B::Struct(vec![
            B::String(std::str::from_utf8(id)?.into()),
            B::String(std::str::from_utf8(label)?.into()),
        ]));
    }
    let mut bytes = 128 + blob.len() + actions.len() * 24;
    let mut text = |n| -> Result<B> {
        let s = stmt.text(n)?;
        bytes += s.len();
        Ok(B::String(s))
    };
    let row = B::Struct(vec![
        text(0)?,
        B::I64(stmt.int(1)?),
        text(2)?,
        text(3)?,
        text(4)?,
        text(5)?,
        text(6)?,
        text(7)?,
        array("(ss)", actions),
        B::I32(stmt.int(9)?.try_into()?),
        B::Bool(stmt.int(10)? != 0),
    ]);
    *budget = budget
        .checked_sub(bytes)
        .ok_or("history reply too large, request fewer rows")?;
    Ok(row)
}

pub(super) struct Store {
    root: PathBuf,
    db: Db,
    active: BTreeMap<u32, (u64, String)>,
}

impl Store {
    pub fn open() -> Result<Self> {
        let root = std::env::var_os("XDG_CACHE_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| {
                std::env::var_os("HOME")
                    .map(|home| PathBuf::from(home).join(".cache"))
                    .filter(|p| p.is_absolute())
            })
            .ok_or("no cache directory")?
            .join("xfce4/notifyd");
        private_dir(&root)?;
        let path = root.join("log.sqlite");
        if !path.try_exists()? {
            fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&path)?;
        }
        if !path.symlink_metadata()?.is_file() {
            return Err("unexpected history file".into());
        }
        let db = Db::open(&path)?;
        db.run("CREATE TABLE IF NOT EXISTS notifications(id TEXT PRIMARY KEY NOT NULL,timestamp INTEGER NOT NULL,tz_identifier TEXT NOT NULL,app_id TEXT,app_name TEXT,icon_id TEXT,summary TEXT,body TEXT,actions BLOB,expire_timeout INTEGER,is_read INTEGER NOT NULL DEFAULT FALSE) STRICT",&[])?;
        db.run("CREATE INDEX IF NOT EXISTS idx_notifications_timestamp ON notifications(timestamp DESC)",&[])?;
        db.run(
            "CREATE INDEX IF NOT EXISTS idx_notifications_is_read ON notifications(is_read)",
            &[],
        )?;
        db.run(
            "CREATE INDEX IF NOT EXISTS idx_notifications_icon_id ON notifications(icon_id)",
            &[],
        )?;
        if let Err(e) = migrate::run(&root, &db) {
            eprintln!("Hexface left legacy history staged for recovery: {e}");
        }
        Ok(Self {
            root,
            db,
            active: BTreeMap::new(),
        })
    }
    fn cleanup(&self, candidates: std::collections::BTreeSet<String>) {
        for id in candidates {
            let _ = icons::release(&self.root, &self.db, &id);
        }
    }
    pub fn append(
        &mut self,
        n: Notice,
        time: i64,
        limit: Option<u32>,
        replacing: bool,
    ) -> Result<Vec<Signal>> {
        let icon = icons::cache(&self.root, &n);
        // Verify the row still exists. A client may clear or truncate the
        // log while the corresponding bubble remains on screen.
        if let Some((_, row)) = self.active.remove(&n.id) {
            if replacing && self.db.prepare(
                "SELECT 1 FROM notifications WHERE id=? AND summary=? AND body=? AND icon_id=?",
                &[Text(&row), Text(&n.summary), Text(&n.body), Text(&icon)],
            )?.next()? {
                self.active.insert(n.id, (n.ticket.1, row));
                return Ok(vec![]);
            }
        }
        let entry = Entry {
            time,
            tz: migrate::zone(),
            app: n.app,
            icon,
            summary: n.summary,
            body: n.body,
            actions: n.actions,
            timeout: n.timeout,
            read: false,
        };
        let mut removed = Default::default();
        let mut signals = Vec::new();
        let id = self.db.atomic(|| {
            let id = entry.insert(&self.db)?;
            signals.push(Signal::Added(id.clone()));
            if let Some(k) = limit {
                self.truncate(k, &mut removed, &mut signals)?;
            }
            Ok(id)
        });
        match id {
            Ok(id) => {
                // Keep stale mappings bounded even when overload drops a close job.
                if self.active.len() > MAX_NOTIFICATIONS {
                    if let Some((&oldest, _)) = self.active.iter().min_by_key(|(_, (seq, _))| *seq)
                    {
                        self.active.remove(&oldest);
                    }
                }
                self.active.insert(n.id, (n.ticket.1, id));
                self.cleanup(removed);
                Ok(signals)
            }
            Err(e) => {
                let _ = icons::release(&self.root, &self.db, &entry.icon);
                Err(e)
            }
        }
    }
    pub fn close(&mut self, ticket: Ticket, dismissed: bool) -> Result<Vec<Signal>> {
        if let Some((generation, row)) = self.active.remove(&ticket.0) {
            if dismissed && generation == ticket.1 {
                return self.change(Op::Read(vec![row]));
            }
        }
        Ok(vec![])
    }
    fn truncate(
        &self,
        n: u32,
        removed: &mut std::collections::BTreeSet<String>,
        signals: &mut Vec<Signal>,
    ) -> Result<()> {
        let sql = format!(
            "DELETE FROM notifications WHERE rowid IN (SELECT rowid FROM notifications ORDER BY {ORDER} LIMIT -1 OFFSET ?) RETURNING icon_id"
        );
        let mut stmt = self.db.prepare(&sql, &[Int(n.into())])?;
        let mut changed = false;
        while stmt.next()? {
            changed = true;
            removed.insert(stmt.text(0)?);
        }
        if changed {
            signals.push(if n == 0 {
                Signal::Cleared
            } else {
                Signal::Truncated(n)
            });
        }
        Ok(())
    }
    pub fn change(&self, op: Op) -> Result<Vec<Signal>> {
        let mut removed = std::collections::BTreeSet::new();
        let mut signals = Vec::new();
        self.db.atomic(|| {
            match op {
                Op::Read(ids) => {
                    for id in ids {
                        if self.db.run(
                            "UPDATE notifications SET is_read=1 WHERE id=? AND is_read=0",
                            &[Text(&id)],
                        )? {
                            signals.push(Signal::Changed(id));
                        }
                    }
                }
                Op::ReadAll => {
                    if self
                        .db
                        .run("UPDATE notifications SET is_read=1 WHERE is_read=0", &[])?
                    {
                        signals.push(Signal::Changed(String::new()));
                    }
                }
                Op::Delete(ids) => {
                    for id in ids {
                        let mut stmt = self.db.prepare(
                            "DELETE FROM notifications WHERE id=? RETURNING icon_id",
                            &[Text(&id)],
                        )?;
                        if stmt.next()? {
                            removed.insert(stmt.text(0)?);
                            stmt.next()?;
                            signals.push(Signal::Deleted(id.clone()));
                        }
                    }
                }
                Op::ClearKeepIcons => {
                    self.truncate(0, &mut removed, &mut signals)?;
                    removed.clear();
                }
                Op::Truncate(k) => self.truncate(k, &mut removed, &mut signals)?,
                _ => return Err("invalid history operation".into()),
            }
            Ok(())
        })?;
        self.cleanup(removed);
        Ok(signals)
    }
    pub fn execute(&self, op: Op) -> Result<(Vec<B>, Vec<Signal>)> {
        let mut budget = WIRE_BUDGET;
        let reply = match op {
            Op::Get(id) => {
                let mut q = self.db.prepare(
                    &format!("SELECT {COLUMNS} FROM notifications WHERE id=?"),
                    &[Text(&id)],
                )?;
                if !q.next()? {
                    return Err("log entry not found".into());
                }
                tuple(&q, &mut budget)?
            }
            Op::List(cursor, count, unread) => {
                // Resolve the cursor and page in one statement. A deleted cursor
                // is reported explicitly, never interpreted as the first page.
                let sql=format!("WITH anchor AS (SELECT timestamp,rowid FROM notifications WHERE id=?1)
                    SELECT {COLUMNS} FROM notifications
                    WHERE (?1='' OR (timestamp,rowid)<(SELECT * FROM anchor)) AND (?2=0 OR is_read=0)
                    ORDER BY {ORDER} LIMIT ?3");
                let mut q = self.db.prepare(
                    &sql,
                    &[Text(&cursor), Int(unread.into()), Int(count.into())],
                )?;
                let mut rows = Vec::new();
                while q.next()? {
                    rows.push(tuple(&q, &mut budget)?);
                }
                if !cursor.is_empty()
                    && rows.is_empty()
                    && !self
                        .db
                        .prepare("SELECT 1 FROM notifications WHERE id=?", &[Text(&cursor)])?
                        .next()?
                {
                    return Err("log entry not found".into());
                }
                array(ENTRY, rows)
            }
            Op::Unread => B::Bool(
                self.db
                    .prepare("SELECT 1 FROM notifications WHERE is_read=0 LIMIT 1", &[])?
                    .next()?,
            ),
            Op::Counts => {
                let mut q=self.db.prepare("SELECT COALESCE(app_id,''),count(*) FROM notifications GROUP BY COALESCE(app_id,'')",&[])?;
                let mut result = Vec::new();
                while q.next()? {
                    let app = q.text(0)?;
                    budget = budget
                        .checked_sub(app.len() + 64)
                        .ok_or("history counts too large")?;
                    result.push(B::DictEntry(
                        Box::new(B::String(app)),
                        Box::new(B::U32(q.int(1)?.try_into()?)),
                    ));
                }
                array("{su}", result)
            }
            edit => return Ok((vec![], self.change(edit)?)),
        };
        Ok((vec![reply], vec![]))
    }
}
