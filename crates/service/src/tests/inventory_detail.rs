// Tests for service overview light summaries and inventory detail (MH-P22, T2).
use super::*;

pub(super) fn meta(id: &str, sender: Option<&str>, received: Option<i64>) -> Metadata {
    Metadata {
        id: id.into(),
        thread: Some(format!("t-{id}")),
        sender: sender.map(str::to_string),
        received,
        unread: Some(false),
        estimated_bytes: Some(256),
    }
}

pub(super) fn commit(engine: &Engine, account: &str, messages: Vec<Metadata>, next: Option<&str>) {
    let work = engine
        .reserve(account, 100)
        .expect("reserve")
        .expect("work");
    engine
        .commit_batch(
            mailherd_engine::CommitBatch {
                account: work.account,
                run_id: work.run_id,
                generation: work.generation,
                reservation: work.reservation,
                version: work.version,
                input_cursor: work.cursor,
                next_cursor: next.map(str::to_string),
                messages,
            },
            100,
        )
        .expect("commit");
}

pub(super) fn test_service(dir: &TempDir) -> (Service, Engine) {
    let engine = Engine::open(dir.db_path()).expect("open");
    let vault = Vault::new(dir.vault_dir());
    let service = Service::new(
        engine.clone(),
        vault,
        Arc::new(NoopGmail),
        Arc::new(NoopBrowser),
    );
    (service, engine)
}

struct NoopGmail;
impl GmailConnector for NoopGmail {
    fn authorize(
        &self,
        _: &[u8],
        _: &dyn BrowserOpener,
        _: &(dyn Fn() -> bool + Sync),
        _: Duration,
    ) -> Result<Authorized, ServiceError> {
        Err(ServiceError::Unsupported)
    }
    fn profile_email(&self, _: &Credential) -> Result<String, ServiceError> {
        Err(ServiceError::Unsupported)
    }
    fn provider(
        &self,
        _: &Credential,
        _: Box<dyn Fn(&Secret) -> bool + Send>,
    ) -> Result<Box<dyn MailProvider>, ServiceError> {
        Err(ServiceError::Unsupported)
    }
    fn revoke(&self, _: &Credential) -> Result<(), ServiceError> {
        Ok(())
    }
}

struct NoopBrowser;
impl BrowserOpener for NoopBrowser {
    fn open(&self, _: &str) -> Result<(), ServiceError> {
        Ok(())
    }
}

#[test]
fn overview_returns_light_summary_without_senders_or_periods_maps() {
    let dir = TempDir::new();
    let (service, engine) = test_service(&dir);
    engine
        .add_account("A", "Personal", SAMPLE_PROVIDER, None)
        .expect("add");
    engine.authorize("A", None).expect("auth");
    engine
        .start_inventory("A", "r1", SAMPLE_CUTOFF)
        .expect("start");
    commit(
        &engine,
        "A",
        vec![
            meta("1", Some("alice@example.test"), Some(SAMPLE_CUTOFF - 10)),
            meta("2", None, None),
        ],
        None,
    );

    let items = service.overview().expect("overview");
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].report.processed, 2);
    assert_eq!(items[0].report.top_senders.len(), 2);

    // Verify serialized top-level field names are camelCase without adding serde_json.
    let keys = struct_field_names(&items[0].report);
    assert!(keys.contains(&"topSenders"));
    assert!(!keys.contains(&"senders"));
    assert!(!keys.contains(&"periods"));
    assert!(!keys.contains(&"cursor"));
    assert!(!keys.contains(&"credentials"));
}

fn struct_field_names<T: Serialize>(value: &T) -> Vec<&'static str> {
    struct Collector(Vec<&'static str>);
    #[derive(Debug)]
    struct DummyErr;
    impl std::fmt::Display for DummyErr {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("dummy")
        }
    }
    impl std::error::Error for DummyErr {}
    impl serde::ser::Error for DummyErr {
        fn custom<M: std::fmt::Display>(_: M) -> Self {
            DummyErr
        }
    }
    struct StructSer<'a>(&'a mut Vec<&'static str>);
    impl serde::ser::SerializeStruct for StructSer<'_> {
        type Ok = ();
        type Error = DummyErr;
        fn serialize_field<V: ?Sized + Serialize>(
            &mut self,
            key: &'static str,
            _: &V,
        ) -> Result<(), DummyErr> {
            self.0.push(key);
            Ok(())
        }
        fn end(self) -> Result<(), DummyErr> {
            Ok(())
        }
    }
    struct Ignored;
    macro_rules! ignore_seq {
        ($t:ident, $push:ident, $m:ident) => {
            impl serde::ser::$t for Ignored {
                type Ok = ();
                type Error = DummyErr;
                fn $push<V: ?Sized + Serialize>(&mut self, _: &V) -> Result<(), DummyErr> {
                    Ok(())
                }
                fn $m(self) -> Result<(), DummyErr> {
                    Ok(())
                }
            }
        };
    }
    ignore_seq!(SerializeSeq, serialize_element, end);
    ignore_seq!(SerializeTuple, serialize_element, end);
    ignore_seq!(SerializeTupleStruct, serialize_field, end);
    ignore_seq!(SerializeTupleVariant, serialize_field, end);
    impl serde::ser::SerializeMap for Ignored {
        type Ok = ();
        type Error = DummyErr;
        fn serialize_key<K: ?Sized + Serialize>(&mut self, _: &K) -> Result<(), DummyErr> {
            Ok(())
        }
        fn serialize_value<V: ?Sized + Serialize>(&mut self, _: &V) -> Result<(), DummyErr> {
            Ok(())
        }
        fn end(self) -> Result<(), DummyErr> {
            Ok(())
        }
    }
    impl serde::ser::SerializeStructVariant for Ignored {
        type Ok = ();
        type Error = DummyErr;
        fn serialize_field<V: ?Sized + Serialize>(
            &mut self,
            _: &'static str,
            _: &V,
        ) -> Result<(), DummyErr> {
            Ok(())
        }
        fn end(self) -> Result<(), DummyErr> {
            Ok(())
        }
    }
    impl<'a> serde::Serializer for &'a mut Collector {
        type Ok = ();
        type Error = DummyErr;
        type SerializeSeq = Ignored;
        type SerializeTuple = Ignored;
        type SerializeTupleStruct = Ignored;
        type SerializeTupleVariant = Ignored;
        type SerializeMap = Ignored;
        type SerializeStruct = StructSer<'a>;
        type SerializeStructVariant = Ignored;
        fn serialize_bool(self, _: bool) -> Result<(), DummyErr> {
            Ok(())
        }
        fn serialize_i8(self, _: i8) -> Result<(), DummyErr> {
            Ok(())
        }
        fn serialize_i16(self, _: i16) -> Result<(), DummyErr> {
            Ok(())
        }
        fn serialize_i32(self, _: i32) -> Result<(), DummyErr> {
            Ok(())
        }
        fn serialize_i64(self, _: i64) -> Result<(), DummyErr> {
            Ok(())
        }
        fn serialize_u8(self, _: u8) -> Result<(), DummyErr> {
            Ok(())
        }
        fn serialize_u16(self, _: u16) -> Result<(), DummyErr> {
            Ok(())
        }
        fn serialize_u32(self, _: u32) -> Result<(), DummyErr> {
            Ok(())
        }
        fn serialize_u64(self, _: u64) -> Result<(), DummyErr> {
            Ok(())
        }
        fn serialize_f32(self, _: f32) -> Result<(), DummyErr> {
            Ok(())
        }
        fn serialize_f64(self, _: f64) -> Result<(), DummyErr> {
            Ok(())
        }
        fn serialize_char(self, _: char) -> Result<(), DummyErr> {
            Ok(())
        }
        fn serialize_str(self, _: &str) -> Result<(), DummyErr> {
            Ok(())
        }
        fn serialize_bytes(self, _: &[u8]) -> Result<(), DummyErr> {
            Ok(())
        }
        fn serialize_none(self) -> Result<(), DummyErr> {
            Ok(())
        }
        fn serialize_some<V: ?Sized + Serialize>(self, _: &V) -> Result<(), DummyErr> {
            Ok(())
        }
        fn serialize_unit(self) -> Result<(), DummyErr> {
            Ok(())
        }
        fn serialize_unit_struct(self, _: &'static str) -> Result<(), DummyErr> {
            Ok(())
        }
        fn serialize_unit_variant(
            self,
            _: &'static str,
            _: u32,
            _: &'static str,
        ) -> Result<(), DummyErr> {
            Ok(())
        }
        fn serialize_newtype_struct<V: ?Sized + Serialize>(
            self,
            _: &'static str,
            _: &V,
        ) -> Result<(), DummyErr> {
            Ok(())
        }
        fn serialize_newtype_variant<V: ?Sized + Serialize>(
            self,
            _: &'static str,
            _: u32,
            _: &'static str,
            _: &V,
        ) -> Result<(), DummyErr> {
            Ok(())
        }
        fn serialize_seq(self, _: Option<usize>) -> Result<Ignored, DummyErr> {
            Ok(Ignored)
        }
        fn serialize_tuple(self, _: usize) -> Result<Ignored, DummyErr> {
            Ok(Ignored)
        }
        fn serialize_tuple_struct(self, _: &'static str, _: usize) -> Result<Ignored, DummyErr> {
            Ok(Ignored)
        }
        fn serialize_tuple_variant(
            self,
            _: &'static str,
            _: u32,
            _: &'static str,
            _: usize,
        ) -> Result<Ignored, DummyErr> {
            Ok(Ignored)
        }
        fn serialize_map(self, _: Option<usize>) -> Result<Ignored, DummyErr> {
            Ok(Ignored)
        }
        fn serialize_struct(self, _: &'static str, _: usize) -> Result<StructSer<'a>, DummyErr> {
            Ok(StructSer(&mut self.0))
        }
        fn serialize_struct_variant(
            self,
            _: &'static str,
            _: u32,
            _: &'static str,
            _: usize,
        ) -> Result<Ignored, DummyErr> {
            Ok(Ignored)
        }
    }
    let mut c = Collector(Vec::new());
    value.serialize(&mut c).expect("serialize");
    c.0
}

#[test]
fn detail_combines_accounts_handles_never_started_and_search_rules() {
    let dir = TempDir::new();
    let (service, engine) = test_service(&dir);

    engine
        .add_account("A", "Personal", SAMPLE_PROVIDER, None)
        .expect("add A");
    engine.authorize("A", None).expect("auth A");
    engine
        .start_inventory("A", "r1", SAMPLE_CUTOFF)
        .expect("start A");
    commit(
        &engine,
        "A",
        vec![
            meta("a1", Some("shared@example.test"), Some(SAMPLE_CUTOFF - 10)),
            meta("a2", Some("Álvaro@example.test"), Some(SAMPLE_CUTOFF - 10)),
            meta("a3", Some("unknown"), Some(SAMPLE_CUTOFF - 10)),
            meta("a4", None, None),
        ],
        None,
    );

    engine
        .add_account("B", "Trabajo", SAMPLE_PROVIDER, None)
        .expect("add B");
    engine.authorize("B", None).expect("auth B");
    engine
        .start_inventory("B", "r1", SAMPLE_CUTOFF)
        .expect("start B");
    commit(
        &engine,
        "B",
        vec![
            meta("b1", Some("shared@example.test"), Some(SAMPLE_CUTOFF - 10)),
            meta("b2", None, None),
        ],
        None,
    );

    // Account that never started contributes zero and is still listed.
    engine
        .add_account("C", "Nueva", SAMPLE_PROVIDER, None)
        .expect("add C");

    let all = service.detail(None, None).expect("detail all");
    assert!(all.combined);
    assert_eq!(all.account, None);
    assert_eq!(all.accounts.len(), 3);
    assert_eq!(all.processed, 6);
    assert_eq!(all.distinct_senders, 3);
    assert_eq!(all.matched_senders, 4);
    assert_eq!(
        all.senders[0].sender.as_deref(),
        Some("shared@example.test")
    );
    assert_eq!(all.senders[0].count, 2);
    // Literal "unknown" and null remain distinct!
    assert_eq!(
        all.senders
            .iter()
            .find(|s| s.sender.as_deref() == Some("unknown"))
            .map(|s| s.count),
        Some(1)
    );
    assert_eq!(
        all.senders
            .iter()
            .find(|s| s.sender.is_none())
            .map(|s| s.count),
        Some(2)
    );
    // Never-started account C is present with status pending and 0 processed.
    let c = all
        .accounts
        .iter()
        .find(|a| a.account.id == "C")
        .expect("account C");
    assert_eq!(c.status, "pending");
    assert!(!c.complete);
    assert_eq!(c.processed, 0);

    // Unicode lowercase + trim + substring search.
    let found = service
        .detail(None, Some("  álvaro  "))
        .expect("search alvaro");
    assert_eq!(found.distinct_senders, 3);
    assert_eq!(found.matched_senders, 1);
    assert_eq!(
        found.senders[0].sender.as_deref(),
        Some("Álvaro@example.test")
    );

    // Non-empty search must NOT match null senders, only literal "unknown".
    let unknown_search = service
        .detail(None, Some("unknown"))
        .expect("search unknown");
    assert_eq!(unknown_search.matched_senders, 1);
    assert_eq!(unknown_search.senders[0].sender.as_deref(), Some("unknown"));

    // Empty/whitespace search returns all including null senders.
    let empty_search = service.detail(None, Some("   ")).expect("empty search");
    assert_eq!(empty_search.matched_senders, 4);

    // Single unknown account returns generic Denied.
    assert_eq!(
        service.detail(Some("does-not-exist"), None),
        Err(ServiceError::Denied)
    );
}

#[test]
fn detail_caps_senders_at_200_and_reports_total_matches() {
    let dir = TempDir::new();
    let (service, engine) = test_service(&dir);
    engine
        .add_account("BIG", "Big", SAMPLE_PROVIDER, None)
        .expect("add");
    engine.authorize("BIG", None).expect("auth");
    engine
        .start_inventory("BIG", "r1", SAMPLE_CUTOFF)
        .expect("start");
    let rows: Vec<Metadata> = (0..250)
        .map(|i| {
            meta(
                &format!("m-{i}"),
                Some(&format!("s{i:03}@example.test")),
                Some(SAMPLE_CUTOFF - 10),
            )
        })
        .collect();
    commit(&engine, "BIG", rows, None);

    let detail = service.detail(Some("BIG"), None).expect("detail");
    assert_eq!(detail.distinct_senders, 250);
    assert_eq!(detail.matched_senders, 250);
    assert_eq!(detail.senders.len(), 200);
    assert!(!detail.combined);
    assert_eq!(detail.account.as_deref(), Some("BIG"));

    let keys = struct_field_names(&detail);
    assert!(keys.contains(&"distinctSenders"));
    assert!(keys.contains(&"matchedSenders"));
    assert!(!keys.contains(&"cursor"));
}

#[test]
fn search_ignores_case_letter_by_letter() {
    let dir = TempDir::new();
    let (service, engine) = test_service(&dir);
    engine
        .ensure_started("A", "A", SAMPLE_PROVIDER, "r", SAMPLE_CUTOFF)
        .expect("start");
    let senders = [
        "ΌΣΚΑΡ@x.test",
        "ΟΔΟΣ@x.test",
        "ẞ@x.test",
        "I@x.test",
        "straße@x.test",
    ];
    let rows = senders.iter().map(|s| meta(s, Some(s), None)).collect();
    commit(&engine, "A", rows, None);
    for (query, matches) in [
        ("ΌΣ", 1),
        ("όσκαρ", 1),
        ("οδοσ", 1),
        ("οδος", 1),
        ("ß@", 1),
        ("ss@", 1),
        ("STRASSE", 1),
        ("STRAẞE", 1),
        ("i@", 1),
        ("ı", 0),
    ] {
        let found = service.detail(None, Some(query)).expect("detail");
        assert_eq!(found.matched_senders, matches, "{query}");
    }
}

#[test]
fn unknown_senders_are_counted_even_when_the_list_is_cut() {
    let dir = TempDir::new();
    let (service, engine) = test_service(&dir);
    engine
        .ensure_started("A", "A", SAMPLE_PROVIDER, "r", SAMPLE_CUTOFF)
        .expect("start");
    let mut rows = vec![meta("none", None, None)];
    for i in 0..400 {
        let sender = format!("s{}@x.test", i / 2);
        rows.push(meta(&format!("m{i}"), Some(&sender), None));
    }
    commit(&engine, "A", rows, None);
    let detail = service.detail(Some("A"), None).expect("detail");
    assert!(detail.senders.iter().all(|s| s.sender.is_some()));
    assert_eq!((detail.unknown_senders, detail.distinct_senders), (1, 200));
    let searched = service.detail(Some("A"), Some("s1@")).expect("detail");
    assert_eq!((searched.unknown_senders, searched.matched_senders), (1, 1));
}

#[test]
fn detail_sums_every_figure_and_orders_months_and_senders() {
    let dir = TempDir::new();
    let (service, engine) = test_service(&dir);
    for id in ["A", "B"] {
        engine
            .ensure_started(id, id, SAMPLE_PROVIDER, "r", SAMPLE_CUTOFF)
            .expect("start");
        let rows = vec![
            meta("1", Some("a@example.test"), Some(SAMPLE_CUTOFF - 10)),
            meta("2", Some("z@example.test"), Some(0)),
            meta("3", Some("z@example.test"), None),
        ];
        commit(&engine, id, rows, None);
    }
    let all = service.detail(None, None).expect("detail");
    assert_eq!((all.processed, all.threads, all.read), (6, 6, 6));
    assert_eq!((all.estimated_bytes, all.known), (1536, 6));
    assert!(all.accounts.iter().all(|a| a.cutoff == SAMPLE_CUTOFF));
    assert_eq!(all.senders[0].sender.as_deref(), Some("z@example.test"));
    let months: Vec<_> = all
        .periods
        .iter()
        .map(|p| (p.period.as_deref(), p.count))
        .collect();
    assert_eq!(
        months,
        [(Some("1970-01"), 2), (Some("2026-02"), 2), (None, 2)]
    );
}
