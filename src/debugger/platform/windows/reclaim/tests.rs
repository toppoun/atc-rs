//! Sessions are made the way their owner and hosts make them, with the production functions of the
//! store, and read with the production [`Records::read`]. What a later atc concludes is asked of the
//! production [`judge`], with the start of Windows and the names of jobs given by the test where a
//! restart has to be simulated: that says nothing about a real restart (DBG1_WC3_DESIGN.md 0.1).

use super::*;
use crate::debugger::bridge::{AdapterResult, AdapterStarted, Left};
use crate::debugger::platform::windows::account::SameAccount;
use crate::debugger::platform::windows::host::HostProof;
use crate::debugger::platform::windows::job::tests::restrict;
use crate::debugger::platform::windows::ledger::{Ledger, Tally};
use crate::debugger::platform::windows::pipe::Lingering;
use crate::debugger::platform::windows::test_support::{Member, idle_program, quiet};
use crate::debugger::types::{EditorStart, Stream};
use serde_json::json;
use std::cell::RefCell;
use std::path::PathBuf;

const LIMIT: Duration = Duration::from_secs(30);
const EARLIER: &str = "an earlier start of Windows";

/// The account of this process with the ordinary rights of a user, the configuration that has been
/// verified. The records here are only data, so the tests make the configuration that they need:
/// the runners of the CI run elevated, which is refused everywhere (S-9).
fn account() -> Account {
    let account = Account::current().unwrap();
    let user = serde_json::to_value(&account).unwrap()["user"].clone();
    let standard = changed(&account, |value| {
        value["integrity"] = json!(0x2000);
        value["elevated"] = json!(false);
        value["owner"] = user;
    });
    assert_eq!(standard.support(), Ok(Support::Standard));
    standard
}

/// `account` with `change` made to its record.
fn changed(account: &Account, change: impl FnOnce(&mut serde_json::Value)) -> Account {
    let mut value = serde_json::to_value(account).unwrap();
    change(&mut value);
    serde_json::from_value(value).unwrap()
}

/// The same user, elevated: a configuration that has not been verified.
fn elevated(account: &Account) -> Account {
    changed(account, |value| {
        value["integrity"] = json!(0x3000);
        value["elevated"] = json!(true);
        value["owner"] = json!("S-1-5-32-544");
    })
}

/// The same, in another logon session.
fn other_logon(account: &Account) -> Account {
    changed(account, |value| value["logon"] = json!(1))
}

fn boot() -> String {
    boot_session().unwrap()
}

fn now(boot: &str) -> Now {
    Now {
        boot: boot.to_owned(),
        account: Account::current(),
    }
}

fn adapter(number: u32) -> AdapterInstanceId {
    AdapterInstanceId(number)
}

/// A session as its owner made it, and what its hosts and its owner recorded since. Nothing holds
/// its locks unless a test takes one.
struct Fixture {
    _temp: tempfile::TempDir,
    store: Store,
    session: SessionId,
    account: Account,
    boot: String,
}

impl Fixture {
    fn new() -> Self {
        Self::with(account(), boot())
    }

    fn with(account: Account, boot: String) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let store = Store::open_at(&temp.path().join("state"), &["atc", "debugger"]).unwrap();
        let session = SessionId::random().unwrap();
        let record = SessionAccount {
            record: SessionRecord {
                protocol: PROTOCOL,
                session: session.clone(),
                boot: boot.clone(),
            },
            account: account.clone(),
        };
        store.publish_session(&session, SESSION, &record).unwrap();
        Self {
            _temp: temp,
            store,
            session,
            account,
            boot,
        }
    }

    fn dir(&self) -> SessionDir {
        SessionDir::open(&self.store.sessions, &self.session).unwrap()
    }

    fn record(&self) -> SessionAccount {
        self.dir().root.read(SESSION).unwrap().unwrap()
    }

    fn lock(&self, number: u32) -> PathBuf {
        self.dir()
            .adapters
            .file(&bridge::adapter_lock(adapter(number)))
    }

    fn publish(directory: &PrivateDir, name: &str, value: &impl Serialize) {
        let _ = directory.remove_file(name);
        directory.publish(name, value).unwrap();
    }

    /// A host took `number`: its lock file exists.
    fn number(&self, number: u32) {
        self.dir()
            .adapters
            .create_file(&bridge::adapter_lock(adapter(number)), b"")
            .unwrap();
    }

    /// `started` alone, without a lock file.
    fn started_only(&self, number: u32) -> Nonce {
        let nonce = Nonce::random().unwrap();
        let started = HostStarted {
            started: AdapterStarted {
                protocol: PROTOCOL,
                adapter: adapter(number),
                nonce: nonce.clone(),
                start: EditorStart(number),
            },
            account: self.account.clone(),
        };
        Self::publish(&self.dir().adapters, &numbered(number, "started"), &started);
        nonce
    }

    /// A host took `number` and registered.
    fn register(&self, number: u32) -> Nonce {
        self.number(number);
        self.started_only(number)
    }

    fn skip(&self, number: u32) {
        let skipped = Skipped {
            adapter: adapter(number),
        };
        Self::publish(&self.dir().adapters, &numbered(number, "skipped"), &skipped);
    }

    /// The host of `number` asked for `generation`.
    fn request(&self, generation: u32, number: u32, nonce: &Nonce) {
        let request = GenerationRequest {
            session: self.session.clone(),
            adapter: adapter(number),
            adapter_nonce: nonce.clone(),
            generation: ExecutionGeneration(generation),
            nonce: Nonce::random().unwrap(),
        };
        let name = numbered(generation, "request");
        Self::publish(&self.dir().generations, &name, &request);
    }

    fn answer(&self, generation: u32, number: u32, answer: ReadyAnswer) {
        let ready = Ready {
            session: self.session.clone(),
            adapter: adapter(number),
            generation: ExecutionGeneration(generation),
            nonce: Nonce::random().unwrap(),
            answer,
        };
        Self::publish(
            &self.dir().generations,
            &numbered(generation, "ready"),
            &ready,
        );
    }

    /// The owner permitted the host of `number` a start in its job.
    fn permit(&self, generation: u32, number: u32) {
        let job = job_name(&self.session, adapter(number));
        let grant = Grant::Job { job };
        self.answer(generation, number, ReadyAnswer::Launch { grant });
    }

    fn process(&self, number: u32) {
        let process = AdapterProcess {
            process: ProcessId {
                pid: 4,
                start_seconds: 1,
                start_microseconds: 2,
            },
        };
        Self::publish(&self.dir().adapters, &numbered(number, "process"), &process);
    }

    /// Number `number` registers, asks for generation `number`, is permitted a start, and records
    /// its adapter.
    fn ran(&self, number: u32) -> Nonce {
        let nonce = self.register(number);
        self.request(number, number, &nonce);
        self.permit(number, number);
        self.process(number);
        nonce
    }

    /// The binding of what `ran` permitted.
    fn binding(&self, number: u32, nonce: &Nonce) -> Binding {
        Binding {
            session: self.session.clone(),
            adapter: adapter(number),
            nonce: nonce.clone(),
            generation: ExecutionGeneration(number),
            boot: self.boot.clone(),
        }
    }

    /// What the host of `number` records once it proved the end of its job without its owner.
    fn proved(&self, number: u32, nonce: &Nonce) -> HostResult {
        HostResult {
            result: AdapterResult {
                nonce: nonce.clone(),
                end: AdapterEnd::Stopped {
                    cause: StopCause::OwnerGone,
                },
                left: Left {
                    reclaimed: true,
                    ..Left::default()
                },
            },
            session: self.session.clone(),
            adapter: adapter(number),
            job: Some(job_name(&self.session, adapter(number))),
            generation: Some(ExecutionGeneration(number)),
            account: self.account.clone(),
            boot: self.boot.clone(),
            proof: Some(HostProof {
                members: 2,
                support: Support::Standard,
                in_time: true,
            }),
        }
    }

    fn result(&self, number: u32, result: &impl Serialize) {
        Self::publish(&self.dir().adapters, &numbered(number, "result"), result);
    }

    fn records(&self) -> Records {
        Records::read(&self.store.sessions, &self.session).unwrap()
    }

    /// What a later atc concludes in the same start of Windows. It must not look up a job.
    fn judge(&self) -> Earlier {
        let never = |name: &str| -> io::Result<bool> { panic!("{name} was looked up") };
        judge(&self.records(), &now(&boot()), &never, false)
    }

    /// The same once Windows was started again since the session was made.
    fn judge_later(
        &self,
        exists: &dyn Fn(&str) -> io::Result<bool>,
        removes_after_restart: bool,
    ) -> Earlier {
        judge(
            &self.records(),
            &now("a later start of Windows"),
            exists,
            removes_after_restart,
        )
    }
}

fn absent(_: &str) -> io::Result<bool> {
    Ok(false)
}

#[track_caller]
fn stopped(earlier: Earlier) -> Why {
    match earlier {
        Earlier::Stopped(stop) => stop.why(),
        other => panic!("{other:?}"),
    }
}

#[track_caller]
fn unconfirmed(earlier: Earlier, recovery: Recovery, words: &str) {
    match earlier {
        Earlier::Unconfirmed {
            detail,
            recovery: found,
        } => {
            assert_eq!(found, recovery, "{detail}");
            assert!(detail.contains(words), "{words:?}: {detail}");
        }
        other => panic!("{words:?}: {other:?}"),
    }
}

#[track_caller]
fn working(earlier: Earlier, words: &str) {
    match earlier {
        Earlier::Working(detail) => assert!(detail.contains(words), "{words:?}: {detail}"),
        other => panic!("{words:?}: {other:?}"),
    }
}

/// N-1 and N-4 of DBG1_WC3B2_REVIEW_R1.md, DBG1_WC3_DESIGN.md 19.9: once its owner is gone, the
/// result of a host proves the end of its job only if it is about this session, adapter,
/// registration, generation, job, and start of Windows, was made with the account of the session in
/// the ordinary configuration that has been verified, and says that the host's own proof was made.
#[test]
fn a_host_whose_owner_is_gone_proves_the_end_only_with_a_result_that_fits_in_every_respect() {
    type Change = dyn Fn(&Fixture, &mut HostResult);
    let judged = |change: &Change| {
        let fixture = Fixture::new();
        let nonce = fixture.ran(1);
        let mut result = fixture.proved(1, &nonce);
        change(&fixture, &mut result);
        fixture.result(1, &result);
        fixture.judge()
    };
    assert_eq!(stopped(judged(&|_, _| {})), Why::ByHosts);
    // Whether it came in time does not matter: nothing with a deadline rests on it (N-2).
    let late: &Change = &|_, result| result.proof.as_mut().unwrap().in_time = false;
    assert_eq!(stopped(judged(late)), Why::ByHosts);

    let cases: [(&str, &Change); 15] = [
        ("another session", &|_, result| {
            result.session = SessionId::random().unwrap();
        }),
        ("another adapter", &|_, result| result.adapter = adapter(2)),
        ("another registration", &|_, result| {
            result.result.nonce = Nonce::random().unwrap();
        }),
        ("another generation", &|_, result| {
            result.generation = Some(ExecutionGeneration(2));
        }),
        ("another generation", &|_, result| result.generation = None),
        ("another job", &|fixture, result| {
            result.job = Some(job_name(&fixture.session, adapter(2)));
        }),
        ("another job", &|_, result| result.job = None),
        ("another start of Windows", &|_, result| {
            result.boot = EARLIER.into();
        }),
        ("another account", &|_, result| {
            result.account = other_logon(&result.account);
        }),
        ("configuration that has not been verified", &|_, result| {
            result.proof.as_mut().unwrap().support = Support::Elevated;
        }),
        ("did not prove the end", &|_, result| {
            result.result.left.reclaimed = false;
            result.proof = None;
        }),
        ("did not prove the end", &|_, result| {
            result.result.left.reclaimed = false;
        }),
        ("but not how", &|_, result| result.proof = None),
        ("and that it was not", &|_, result| {
            result.result.left.unclear = vec!["a member could not be held".into()];
        }),
        ("and that it was not", &|_, result| {
            result.result.left.running = vec![ProcessId {
                pid: 8,
                start_seconds: 1,
                start_microseconds: 2,
            }];
        }),
    ];
    for (words, change) in cases {
        unconfirmed(judged(change), Recovery::Restart, words);
    }

    // A session that ran elevated, as its hosts did: not verified, so not taken.
    let fixture = Fixture::with(elevated(&account()), boot());
    let nonce = fixture.ran(1);
    fixture.result(1, &fixture.proved(1, &nonce));
    unconfirmed(fixture.judge(), Recovery::Restart, "ran elevated");
    // The account of the host's registration counts too.
    let fixture = Fixture::new();
    let nonce = fixture.ran(1);
    let mut started = fixture
        .dir()
        .adapters
        .read::<HostStarted>("1.started.json")
        .unwrap()
        .unwrap();
    started.account = other_logon(&started.account);
    Fixture::publish(&fixture.dir().adapters, "1.started.json", &started);
    fixture.result(1, &fixture.proved(1, &nonce));
    unconfirmed(fixture.judge(), Recovery::Restart, "another account");

    // Every permitted job needs its proof, also among several.
    let fixture = Fixture::new();
    let first = fixture.ran(1);
    fixture.ran(2);
    fixture.result(1, &fixture.proved(1, &first));
    unconfirmed(
        fixture.judge(),
        Recovery::Restart,
        "adapter 2: its host left no result",
    );
}

/// The owner and the host are gone at once, or the host could not record its result, or recorded
/// one that this atc cannot read: then nothing proves the end, whatever the reason (N-4).
#[test]
fn without_a_result_that_can_be_read_nothing_proves_the_end() {
    let fixture = Fixture::new();
    fixture.ran(1);
    unconfirmed(fixture.judge(), Recovery::Restart, "left no result");
    // Cut off.
    fixture
        .dir()
        .adapters
        .create_file("1.result.json", b"{\"nonce\":")
        .unwrap();
    unconfirmed(
        fixture.judge(),
        Recovery::Restart,
        "1.result.json cannot be read",
    );
    // Of a form that this atc does not know: the common fields only.
    let fixture = Fixture::new();
    let nonce = fixture.ran(1);
    let common = fixture.proved(1, &nonce).result;
    fixture.result(1, &common);
    unconfirmed(
        fixture.judge(),
        Recovery::Restart,
        "1.result.json cannot be read",
    );
}

/// An adapter that was never permitted a start started nothing (DBG1_WC3_DESIGN.md 6.1, rows 6 and
/// 7, and 19.6): a number with only its lock file (O-2), a number that the owner gave up, a host
/// that registered but did not ask, that asked and got no answer, or that was refused.
#[test]
fn an_adapter_that_was_never_permitted_a_start_started_nothing() {
    assert_eq!(stopped(Fixture::new().judge()), Why::NothingStarted);
    let fixture = Fixture::new();
    fixture.number(1);
    fixture.number(2);
    fixture.skip(2);
    fixture.register(3);
    let asked = fixture.register(4);
    fixture.request(4, 4, &asked);
    let refused = fixture.register(5);
    fixture.request(5, 5, &refused);
    let refusal = ReadyAnswer::Refused {
        message: "no".into(),
    };
    fixture.answer(5, 5, refusal);
    assert_eq!(stopped(fixture.judge()), Why::NothingStarted);
    // With one that ran and proved its end, the session ended by the proof of its host.
    let nonce = fixture.ran(6);
    fixture.result(6, &fixture.proved(6, &nonce));
    assert_eq!(stopped(fixture.judge()), Why::ByHosts);
}

/// Records that contradict each other say nothing that could be relied on: the lock file, `skipped`,
/// `started`, the requests, the permissions, `process`, and `result` have to agree.
#[test]
fn records_that_contradict_each_other_prove_nothing() {
    type Prepare = dyn Fn(&Fixture);
    let cases: [(&str, &Prepare); 9] = [
        ("given up although it had registered", &|fixture| {
            fixture.register(1);
            fixture.skip(1);
        }),
        ("which never registered", &|fixture| fixture.permit(1, 1)),
        ("which never registered", &|fixture| {
            fixture.number(1);
            fixture.skip(1);
            fixture.permit(1, 1);
        }),
        ("but never registered", &|fixture| {
            fixture.number(1);
            fixture.result(1, &fixture.proved(1, &Nonce::random().unwrap()));
        }),
        ("without a permission", &|fixture| {
            fixture.register(1);
            fixture.process(1);
        }),
        ("more than one start", &|fixture| {
            let nonce = fixture.ran(1);
            fixture.request(2, 1, &nonce);
            fixture.permit(2, 1);
            fixture.result(1, &fixture.proved(1, &nonce));
        }),
        ("no lock file", &|fixture| {
            fixture.started_only(1);
        }),
        ("not one of an adapter that registered", &|fixture| {
            fixture.number(1);
            fixture.request(1, 1, &Nonce::random().unwrap());
        }),
        ("names another adapter", &|fixture| {
            fixture.number(1);
            let skipped = Skipped {
                adapter: adapter(2),
            };
            Fixture::publish(&fixture.dir().adapters, "1.skipped.json", &skipped);
        }),
    ];
    for (words, prepare) in cases {
        let fixture = Fixture::new();
        prepare(&fixture);
        unconfirmed(fixture.judge(), Recovery::Restart, words);
    }
}

/// A lock that is held says that something of the session is at work; one that cannot be looked at
/// or is missing is no free one. Every version locks `owner.lock`, so it is looked at first.
#[test]
fn a_session_with_a_lock_that_is_held_or_cannot_be_looked_at_is_not_over() {
    let fixture = Fixture::new();
    let nonce = fixture.ran(1);
    fixture.result(1, &fixture.proved(1, &nonce));
    let directory = fixture.dir();
    {
        let _held = FileLock::take(&directory.owner_lock()).unwrap();
        assert_eq!(fixture.judge(), Earlier::Owned);
    }
    {
        let _held = FileLock::take(&directory.root.file(SessionDir::FILES_LOCK)).unwrap();
        working(fixture.judge(), "its atc process has not finished");
    }
    {
        let _held = FileLock::take(&fixture.lock(1)).unwrap();
        working(
            fixture.judge(),
            "the host of its adapter 1 has not finished",
        );
    }
    {
        let _held = FileLock::create(&directory.root.file(SessionDir::BUILD_LOCK)).unwrap();
        working(fixture.judge(), "its build has not finished");
    }
    // A lock of a build that is over does not stop anything.
    assert_eq!(stopped(fixture.judge()), Why::ByHosts);

    // A directory in place of a lock cannot be looked at as one.
    directory.root.remove_file(SessionDir::FILES_LOCK).unwrap();
    directory.root.create_child(SessionDir::FILES_LOCK).unwrap();
    unconfirmed(fixture.judge(), Recovery::Restart, "cannot be looked at");
    directory.root.remove_child(SessionDir::FILES_LOCK).unwrap();
    unconfirmed(fixture.judge(), Recovery::Restart, "files.lock is missing");
}

/// Records of a session that disappeared while it had an owner leave nothing to rely on in the same
/// start of Windows, also if what is left would prove the end.
#[test]
fn a_session_whose_records_were_lost_is_not_confirmed_to_have_ended() {
    let fixture = Fixture::new();
    let nonce = fixture.ran(1);
    fixture.result(1, &fixture.proved(1, &nonce));
    let lost = Lost {
        detail: "1.started.json does not exist".into(),
    };
    fixture.dir().root.publish(LOST, &lost).unwrap();
    unconfirmed(fixture.judge(), Recovery::Restart, "does not exist");
    fixture.dir().root.remove_file(LOST).unwrap();
    fixture.dir().root.create_file(LOST, b"{").unwrap();
    unconfirmed(
        fixture.judge(),
        Recovery::Restart,
        "disappeared while it ran",
    );
}

/// Proofs of the owner's own ledger about the jobs of `bindings`, in which nothing ran.
fn owner_proofs(ledger: &Ledger, account: &Account, bindings: &[Binding]) -> Vec<Proof> {
    bindings
        .iter()
        .map(|binding| {
            let same = SameAccount::admit(
                &binding.session,
                binding.adapter,
                account,
                Ok(account.clone()),
            )
            .unwrap();
            let job = Job::create(&binding.job()).unwrap();
            let watched = ledger.watch(job, binding.clone(), same).unwrap();
            match watched.settle(&|| Ok(true), Instant::now() + LIMIT) {
                Settlement::Proven(proof) => proof,
                Settlement::Unproven { running, unclear } => panic!("{running:?} {unclear:?}"),
            }
        })
        .collect()
}

/// DBG1_WC3_DESIGN.md 0.1, decision 6: the record of the owner takes exactly one proof of its own
/// for each start that it permitted, about exactly that job, once it permits nothing more.
#[test]
fn the_record_of_an_owner_takes_one_proof_of_its_own_for_each_start_that_it_permitted() {
    let _quiet = quiet();
    let fixture = Fixture::new();
    let account = account();
    let ledger = Ledger::start().unwrap();
    let first = fixture.binding(1, &Nonce::random().unwrap());
    let second = fixture.binding(2, &Nonce::random().unwrap());
    let grants = || {
        let mut grants = Grants::new(&fixture.record());
        grants.enter(&first).unwrap();
        grants.enter(&second).unwrap();
        grants.close()
    };
    let both = [first.clone(), second.clone()];
    let record = Reclaimed::new(grants(), owner_proofs(&ledger, &account, &both)).unwrap();
    let expected = both
        .iter()
        .map(|binding| ReclaimedAdapter {
            adapter: binding.adapter,
            nonce: binding.nonce.clone(),
            generation: binding.generation,
            job: binding.job(),
            members: 0,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        record,
        Reclaimed {
            protocol: PROTOCOL,
            session: fixture.session.clone(),
            boot: fixture.boot.clone(),
            account: account.clone(),
            adapters: expected,
        }
    );

    let refused = |proofs: Vec<Proof>, words: &str| {
        let error = Reclaimed::new(grants(), proofs).unwrap_err();
        assert!(error.contains(words), "{words:?}: {error}");
    };
    refused(
        owner_proofs(&ledger, &account, std::slice::from_ref(&first)),
        "adapter 2 was not proved",
    );
    let mut twice = owner_proofs(&ledger, &account, &both);
    twice.extend(owner_proofs(
        &ledger,
        &account,
        std::slice::from_ref(&first),
    ));
    refused(twice, "adapter 1: proved twice");
    let others = [
        Binding {
            generation: ExecutionGeneration(9),
            ..second.clone()
        },
        Binding {
            nonce: Nonce::random().unwrap(),
            ..second.clone()
        },
        Binding {
            boot: EARLIER.into(),
            ..second.clone()
        },
        Binding {
            adapter: adapter(3),
            ..second.clone()
        },
        Binding {
            session: SessionId::random().unwrap(),
            ..second.clone()
        },
    ];
    for other in others {
        let mut proofs = owner_proofs(&ledger, &account, std::slice::from_ref(&first));
        proofs.extend(owner_proofs(&ledger, &account, &[other]));
        refused(proofs, "not permitted");
    }
    // Another account, which a host of it could have run with as well.
    let mut proofs = owner_proofs(&ledger, &account, std::slice::from_ref(&first));
    proofs.extend(owner_proofs(
        &ledger,
        &other_logon(&account),
        std::slice::from_ref(&second),
    ));
    refused(proofs, "adapter 2: proved with another account");
    // A proof of a host is the host's, whatever it is about.
    let made = Job::create(&second.job()).unwrap();
    let same = SameAccount::admit(&fixture.session, adapter(2), &account, Ok(account.clone()));
    let mut tally = Tally::open(second.clone(), same.unwrap()).unwrap().unwrap();
    let Settlement::Proven(by_host) = tally.settle(Instant::now() + LIMIT) else {
        panic!("not proved");
    };
    drop((tally, made));
    let mut proofs = owner_proofs(&ledger, &account, std::slice::from_ref(&first));
    proofs.push(by_host);
    refused(proofs, "adapter 2: a proof of its host");

    // A configuration that has not been verified proves nothing here.
    let fixture = Fixture::with(elevated(&account), boot());
    let binding = fixture.binding(1, &Nonce::random().unwrap());
    let mut grants = Grants::new(&fixture.record());
    grants.enter(&binding).unwrap();
    let proofs = owner_proofs(&ledger, &elevated(&account), &[binding]);
    let error = Reclaimed::new(grants.close(), proofs).unwrap_err();
    assert!(error.contains("not been verified"), "{error}");

    // A start of another session is not entered, and an adapter is permitted one start.
    let mut grants = Grants::new(&Fixture::new().record());
    assert!(grants.enter(&first).is_err());
    let mut grants = Grants::new(&fixture.record());
    let binding = fixture.binding(1, &Nonce::random().unwrap());
    grants.enter(&binding).unwrap();
    let again = Binding {
        generation: ExecutionGeneration(2),
        ..binding
    };
    assert!(grants.enter(&again).is_err());
}

/// C-9 of DBG1_WC3B3_REVIEW_R1.md: every Restart is a new adapter, permitted in a job of its own, and
/// every one of them stays permitted. The proof that permitted the next generation is the one that
/// the record of the session takes for the adapter before: with no Restart, one, or several, the
/// proofs and the permissions are the same set. A Restart that was refused leaves its adapter to be
/// proved at the end, with the deadline of the end; until that proof is made, there is no record.
#[test]
fn the_proofs_that_permitted_restarts_complete_the_record_of_the_session() {
    let _quiet = quiet();
    let account = account();
    let ledger = Ledger::start().unwrap();
    let fixture = Fixture::new();
    let watch = |binding: &Binding| {
        let same = SameAccount::admit(
            &fixture.session,
            binding.adapter,
            &account,
            Ok(account.clone()),
        );
        let job = Job::create(&binding.job()).unwrap();
        let watched = ledger.watch(job, binding.clone(), same.unwrap()).unwrap();
        fixture.number(binding.adapter.0);
        let member = Member::start(watched.job(), &idle_program());
        (watched, member)
    };
    let mut next = 1;
    for restarts in [0, 1, 3] {
        let mut grants = Grants::new(&fixture.record());
        let mut proofs = Vec::new();
        let mut bindings = Vec::new();
        let mut current = None;
        for _ in 0..=restarts {
            let binding = fixture.binding(next, &Nonce::random().unwrap());
            next += 1;
            grants.enter(&binding).unwrap();
            let (watched, member) = watch(&binding);
            if let Some((before, _)) = current.replace((watched, member)) {
                let lock = fixture.lock(before.adapter().0);
                let deadline = Deadline::after(REPLACEMENT_LIMIT);
                let ended =
                    end_generation(Output::Done(Finished::Complete), &before, &lock, deadline);
                let replaced = replace(ended, before.binding()).unwrap();
                proofs.push(replaced.into_proof());
                // The ledger lets go of the job once its end is proved.
                drop(before);
            }
            bindings.push(binding);
        }
        let (last, member) = current.unwrap();
        let lock = fixture.lock(last.adapter().0);
        let ended = end_generation(
            Output::Unknown,
            &last,
            &lock,
            Deadline::after(crate::debugger::platform::windows::job::END_LIMIT),
        );
        let EndOfJob::Proved(proof) = ended.job else {
            panic!("{ended:?}");
        };
        assert!(member.process.has_ended().unwrap());
        proofs.push(proof);
        let record = Reclaimed::new(grants.close(), proofs).unwrap();
        let proved = record
            .adapters
            .iter()
            .map(|proved| (proved.adapter, proved.generation, proved.members))
            .collect::<Vec<_>>();
        let permitted = bindings
            .iter()
            .map(|binding| (binding.adapter, binding.generation, 1))
            .collect::<Vec<_>>();
        assert_eq!(proved, permitted, "{restarts} restarts");
    }

    // A Restart that was refused: the host of adapter 1 had not ended by the deadline. Its proof
    // is made at the end, once the host is gone; the next adapter was never permitted.
    let first = fixture.binding(next, &Nonce::random().unwrap());
    let mut grants = Grants::new(&fixture.record());
    grants.enter(&first).unwrap();
    let (watched, member) = watch(&first);
    let lock = fixture.lock(first.adapter.0);
    let host = FileLock::take(&lock).unwrap();
    let ended = end_generation(
        Output::Done(Finished::Complete),
        &watched,
        &lock,
        Deadline::after(Duration::from_millis(100)),
    );
    let error = replace(ended, &first).unwrap_err();
    assert!(error.contains("has not ended"), "{error}");
    assert!(member.process.wait(LIMIT).unwrap());
    let closed = grants.close();
    // While its host has not ended, nothing proves it, and there is no record.
    let ended = end_generation(
        Output::Unknown,
        &watched,
        &lock,
        Deadline::after(Duration::from_millis(100)),
    );
    assert!(matches!(ended.job, EndOfJob::HostRuns), "{ended:?}");
    let error = Reclaimed::new(closed, Vec::new()).unwrap_err();
    assert!(error.contains("was not proved"), "{error}");
    drop(host);
    let mut grants = Grants::new(&fixture.record());
    grants.enter(&first).unwrap();
    let ended = end_generation(Output::Unknown, &watched, &lock, Deadline::after(LIMIT));
    let EndOfJob::Proved(proof) = ended.job else {
        panic!("{ended:?}");
    };
    let record = Reclaimed::new(grants.close(), vec![proof]).unwrap();
    assert_eq!(record.adapters.len(), 1);
}

/// O-3 and O-4 of DBG1_WC3B3_REVIEW_R1.md: the record, the files, and the locks of a removal belong to
/// one session; and a record of an adapter number that no session can have contradicts the rest.
#[test]
fn a_removal_takes_only_the_files_and_the_locks_of_the_session_that_ended() {
    let _quiet = quiet();
    let account = account();
    let ledger = Ledger::start().unwrap();
    let proved = Fixture::new();
    let other = Fixture::new();
    let record = |fixture: &Fixture| {
        let binding = fixture.binding(1, &Nonce::random().unwrap());
        let mut grants = Grants::new(&fixture.record());
        grants.enter(&binding).unwrap();
        Reclaimed::new(grants.close(), owner_proofs(&ledger, &account, &[binding])).unwrap()
    };
    let error = record(&proved).publish(&other.dir()).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
    assert!(!other.dir().root.contains(RECLAIMED).unwrap());
    let stop = record(&proved).publish(&proved.dir()).unwrap();

    // The files of another session, or a lock of another one, remove nothing.
    let locks = |fixture: &Fixture| {
        let directory = fixture.dir();
        vec![FileLock::take(&directory.root.file(SessionDir::FILES_LOCK)).unwrap()]
    };
    let stop_again = || Stop {
        session: proved.session.clone(),
        why: Why::Proved,
    };
    for (directory, held) in [(other.dir(), locks(&proved)), (proved.dir(), locks(&other))] {
        let removed = remove_owned(&proved.store, stop_again(), directory, held, &|| false);
        assert!(matches!(removed, Err(Unremoved::Stayed(_))), "{removed:?}");
    }
    // A session of another state directory is not removed through this one.
    let removed = remove_owned(
        &other.store,
        stop_again(),
        proved.dir(),
        locks(&proved),
        &|| false,
    );
    assert!(matches!(removed, Err(Unremoved::Stayed(_))), "{removed:?}");
    for fixture in [&proved, &other] {
        assert!(
            fixture
                .store
                .sessions
                .contains(fixture.session.as_str())
                .unwrap()
        );
    }
    remove_owned(&proved.store, stop, proved.dir(), locks(&proved), &|| false).unwrap();
    assert!(proved.store.sessions.names().unwrap().is_empty());

    // A number beyond what a host takes is a contradiction, whatever else is there.
    let fixture = Fixture::new();
    let nonce = fixture.ran(1);
    fixture.result(1, &fixture.proved(1, &nonce));
    assert_eq!(stopped(fixture.judge()), Why::ByHosts);
    let beyond = host::NUMBERS + 1;
    fixture.number(beyond);
    unconfirmed(
        fixture.judge(),
        Recovery::Restart,
        &format!("records of adapter {beyond}, beyond"),
    );
    let never = |_: &str| -> io::Result<bool> { Ok(false) };
    let Earlier::Unconfirmed { recovery, .. } = fixture.judge_later(&never, true) else {
        panic!("not unconfirmed");
    };
    assert_eq!(recovery, Recovery::Resolve);
}

/// The record of the owner proves the end of a session that could not be removed (DBG1_WC3_DESIGN.md
/// 6.3), but only if it fits the session and what was permitted in it exactly. One that cannot be
/// read is not taken for a missing one.
#[test]
fn the_record_of_the_owner_proves_the_end_only_if_it_fits_exactly() {
    let _quiet = quiet();
    let account = account();
    let ledger = Ledger::start().unwrap();
    let fixture = Fixture::new();
    let bindings = [1, 2].map(|number| fixture.binding(number, &fixture.ran(number)));
    let mut grants = Grants::new(&fixture.record());
    for binding in &bindings {
        grants.enter(binding).unwrap();
    }
    let record =
        Reclaimed::new(grants.close(), owner_proofs(&ledger, &account, &bindings)).unwrap();
    // Without it, nothing proves the end: no host left a result.
    unconfirmed(fixture.judge(), Recovery::Restart, "left no result");
    let stop = record.publish(&fixture.dir()).unwrap();
    assert_eq!(stop.why(), Why::Proved);
    assert_eq!(stopped(fixture.judge()), Why::Proved);
    // Whatever the start of Windows: it is a proof, and no job is looked up for it.
    let never = |name: &str| -> io::Result<bool> { panic!("{name} was looked up") };
    assert_eq!(stopped(fixture.judge_later(&never, false)), Why::Proved);

    type Change = dyn Fn(&mut Reclaimed);
    let cases: [(&str, &Change); 11] = [
        ("another version", &|record| record.protocol = 3),
        ("another session", &|record| {
            record.session = SessionId::random().unwrap();
        }),
        ("another start of Windows", &|record| {
            record.boot = EARLIER.into()
        }),
        ("another account", &|record| {
            record.account = other_logon(&record.account);
        }),
        ("says nothing about adapter 2", &|record| {
            record.adapters.pop();
        }),
        ("adapter 1 is in it twice", &|record| {
            record.adapters[1] = record.adapters[0].clone();
        }),
        ("adapter 3 was never permitted", &|record| {
            let mut other = record.adapters[1].clone();
            other.adapter = adapter(3);
            record.adapters.push(other);
        }),
        ("about another job", &|record| {
            record.adapters[0].generation = ExecutionGeneration(9);
        }),
        ("about another job", &|record| {
            record.adapters[0].nonce = Nonce::random().unwrap();
        }),
        ("about another job", &|record| {
            record.adapters[0].job = record.adapters[1].job.clone();
        }),
        ("says nothing about adapter 1, 2", &|record| {
            record.adapters.clear()
        }),
    ];
    for (words, change) in cases {
        let mut changed = record.clone();
        change(&mut changed);
        Fixture::publish(&fixture.dir().root, RECLAIMED, &changed);
        unconfirmed(fixture.judge(), Recovery::Restart, words);
    }
    fixture.dir().root.remove_file(RECLAIMED).unwrap();
    fixture
        .dir()
        .root
        .create_file(RECLAIMED, b"{\"protocol\":2")
        .unwrap();
    unconfirmed(
        fixture.judge(),
        Recovery::Restart,
        "reclaimed.json cannot be read",
    );

    // A session that ran elevated: its record is not taken either.
    let fixture = Fixture::with(elevated(&account), boot());
    let nonce = fixture.ran(1);
    let elevated_record = Reclaimed {
        protocol: PROTOCOL,
        session: fixture.session.clone(),
        boot: fixture.boot.clone(),
        account: fixture.account.clone(),
        adapters: vec![ReclaimedAdapter {
            adapter: adapter(1),
            nonce,
            generation: ExecutionGeneration(1),
            job: job_name(&fixture.session, adapter(1)),
            members: 1,
        }],
    };
    Fixture::publish(&fixture.dir().root, RECLAIMED, &elevated_record);
    unconfirmed(fixture.judge(), Recovery::Restart, "not been verified");
}

/// DBG1_WC3_DESIGN.md 7.1 and its conditions of approval. Once Windows was started again since a
/// session was made, it counts as ended only if nothing contradicts that: no lock of it is held, all
/// of its records can be read, this atc runs in the Windows session that made its jobs, and no job
/// has one of its names. Each of these that cannot be told is a contradiction too. Even then it stays
/// until removing for this reason is enabled.
#[test]
fn after_windows_was_started_again_only_a_session_without_contradictions_counts_as_ended() {
    let earlier = || {
        let fixture = Fixture::with(account(), EARLIER.into());
        fixture.ran(1);
        fixture
    };
    let fixture = earlier();
    assert_eq!(
        stopped(fixture.judge_later(&absent, true)),
        Why::AfterRestart
    );
    // Not enabled before a real restart was tried.
    unconfirmed(
        fixture.judge_later(&absent, false),
        Recovery::Restart,
        "does not remove it for that reason yet",
    );
    const { assert!(!REMOVES_AFTER_RESTART) };
    // Every number that an adapter could have had is looked up, recorded or not.
    let looked = RefCell::new(Vec::new());
    let looks = |name: &str| -> io::Result<bool> {
        looked.borrow_mut().push(name.to_owned());
        Ok(false)
    };
    stopped(fixture.judge_later(&looks, true));
    let expected = (1..=host::NUMBERS)
        .map(|number| job_name(&fixture.session, adapter(number)))
        .collect::<Vec<_>>();
    assert_eq!(*looked.borrow(), expected);

    // A job of it, or a name that may not be opened, which is not one that does not exist.
    let seventh = job_name(&fixture.session, adapter(7));
    let found = |name: &str| -> io::Result<bool> { Ok(name == seventh) };
    unconfirmed(
        fixture.judge_later(&found, true),
        Recovery::Resolve,
        "a job of it exists",
    );
    let denied = |_: &str| -> io::Result<bool> { Err(io::Error::from_raw_os_error(5)) };
    unconfirmed(
        fixture.judge_later(&denied, true),
        Recovery::Resolve,
        "cannot be told",
    );

    // A held lock is a contradiction then, not a session at work, and one that cannot be looked at
    // is no free one.
    let directory = fixture.dir();
    for lock in [
        directory.owner_lock(),
        directory.root.file(SessionDir::FILES_LOCK),
        fixture.lock(1),
    ] {
        let _held = FileLock::take(&lock).unwrap();
        unconfirmed(
            fixture.judge_later(&absent, true),
            Recovery::Resolve,
            "holds",
        );
    }
    directory.root.remove_file(SessionDir::FILES_LOCK).unwrap();
    directory.root.create_child(SessionDir::FILES_LOCK).unwrap();
    unconfirmed(
        fixture.judge_later(&absent, true),
        Recovery::Resolve,
        "cannot be looked at",
    );

    // A record that cannot be read may say anything.
    let fixture = earlier();
    fixture
        .dir()
        .adapters
        .create_file("1.result.json", b"{")
        .unwrap();
    unconfirmed(
        fixture.judge_later(&absent, true),
        Recovery::Resolve,
        "1.result.json cannot be read",
    );

    // Jobs are named in the Windows session that made them; this atc has to run there, and to
    // know that it does.
    let fixture = Fixture::with(
        changed(&account(), |value| {
            value["session"] = json!(account().windows_session() + 1);
        }),
        EARLIER.into(),
    );
    fixture.ran(1);
    unconfirmed(
        fixture.judge_later(&absent, true),
        Recovery::Resolve,
        "Windows session",
    );
    let fixture = earlier();
    let blind = Now {
        boot: boot(),
        account: Err(io::Error::other("no token for this test")),
    };
    unconfirmed(
        judge(&fixture.records(), &blind, &absent, true),
        Recovery::Resolve,
        "rights of this process",
    );

    // In the same start of Windows, nothing is looked up, and nothing changes.
    let fixture = Fixture::new();
    fixture.ran(1);
    unconfirmed(fixture.judge(), Recovery::Restart, "left no result");

    // A proof stays one whatever the start, and nothing is looked up for it.
    let fixture = Fixture::with(account(), EARLIER.into());
    let nonce = fixture.ran(1);
    fixture.result(1, &fixture.proved(1, &nonce));
    let never = |name: &str| -> io::Result<bool> { panic!("{name} was looked up") };
    assert_eq!(stopped(fixture.judge_later(&never, false)), Why::ByHosts);

    // Records that were lost: the same checks settle it after a restart, and they do not rest on
    // the records, also not for numbers that nothing recorded.
    let fixture = earlier();
    let lost = Lost {
        detail: "2.started.json does not exist".into(),
    };
    fixture.dir().root.publish(LOST, &lost).unwrap();
    assert_eq!(
        stopped(fixture.judge_later(&absent, true)),
        Why::AfterRestart
    );
    let second = job_name(&fixture.session, adapter(2));
    let found = |name: &str| -> io::Result<bool> { Ok(name == second) };
    unconfirmed(
        fixture.judge_later(&found, true),
        Recovery::Resolve,
        "a job of it exists",
    );
}

/// DBG1_WC3_DESIGN.md 0.1, decision 5: a session of another version, or one whose record cannot be
/// read, stays as it is whatever the start of Windows, also if its start can be read. Its owner lock
/// is still looked at first.
#[test]
fn a_session_of_another_version_is_kept_whatever_the_start_of_windows() {
    for made in [boot(), EARLIER.to_owned()] {
        let fixture = Fixture::with(account(), made.clone());
        let session = fixture.session.to_string();
        let records = [
            json!({"protocol": 3, "session": session, "boot": made}),
            json!({"protocol": 1, "boot": made}),
            // This version, without the account that Windows records.
            json!({"protocol": PROTOCOL, "session": session, "boot": made}),
        ];
        for record in records {
            Fixture::publish(&fixture.dir().root, SESSION, &record);
            let judged = judge(&fixture.records(), &now(&boot()), &absent, true);
            unconfirmed(judged, Recovery::Kept, "");
            let _held = FileLock::take(&fixture.dir().owner_lock()).unwrap();
            assert_eq!(
                judge(&fixture.records(), &now(&boot()), &absent, true),
                Earlier::Owned
            );
        }
        fixture.dir().root.remove_file(SESSION).unwrap();
        unconfirmed(
            judge(&fixture.records(), &now(&boot()), &absent, true),
            Recovery::Kept,
            "no record",
        );
    }
    // A record of another session in its place.
    let fixture = Fixture::new();
    let mut record = fixture.record();
    record.record.session = SessionId::random().unwrap();
    Fixture::publish(&fixture.dir().root, SESSION, &record);
    unconfirmed(fixture.judge(), Recovery::Kept, "another session");
    // A directory that cannot be opened.
    let missing = SessionId::random().unwrap();
    unconfirmed(examine(&fixture.store, &missing), Recovery::Kept, "");
}

/// DBG1_WC3_DESIGN.md 9.2 and its conditions of approval: how an adapter ended, from what its host
/// recorded, what the editor announced, and whether the editor is gone, row by row.
#[test]
fn how_an_adapter_ended_is_judged_in_the_order_of_the_table() {
    use AdapterEnd::{Exited, NotStarted, Signalled, Stopped, Unwatched};
    use StopCause::{Asked, EditorGone, OwnerGone};

    let exited = |code: u32| Exited { code: code as i32 };
    let judged = |recorded: &Option<AdapterEnd>, is_dismissed, editor| {
        judge_end(EndEvidence {
            recorded: recorded.clone(),
            is_dismissed,
            editor,
        })
    };
    let editors = [
        None,
        Some(EditorState::Running),
        Some(EditorState::Unknown),
        Some(EditorState::Ended),
    ];
    let alive = &editors[..3];

    // 1 and 2: a failure that is known, whatever was announced, and whatever the editor did. An
    // error status is no proof of a crash, but a Stop does not make one.
    let known = [
        NotStarted {
            message: "x".into(),
        },
        Unwatched {
            message: "x".into(),
        },
        Signalled { signal: 9 },
        exited(0xC000_0005),
        exited(0xC000_013A),
        exited(0xC000_0409),
    ];
    for end in known {
        for editor in editors {
            for is_dismissed in [false, true] {
                let recorded = Some(end.clone());
                assert_eq!(judged(&recorded, is_dismissed, editor), recorded);
            }
        }
    }
    // 3: what the Stop ended normally.
    let normal = [
        exited(0),
        Stopped { cause: Asked },
        Stopped { cause: OwnerGone },
        Stopped { cause: EditorGone },
    ];
    for end in normal {
        for editor in editors {
            let recorded = Some(end.clone());
            assert_eq!(judged(&recorded, true, editor), recorded);
        }
    }
    // 4: what the Stop caused (`taskkill` ends with 1), any other code that is no error status, or
    // nothing, which the Stop kept the host from recording.
    for recorded in [
        Some(exited(1)),
        Some(exited(7)),
        Some(exited(0x8000_0003)),
        Some(exited(0x4000_0015)),
        None,
    ] {
        for editor in editors {
            assert_eq!(
                judged(&recorded, true, editor),
                Some(Stopped { cause: Asked }),
                "{recorded:?}"
            );
        }
    }
    // 5: no announcement, and the editor is gone, with the host.
    for recorded in [
        None,
        Some(exited(0)),
        Some(exited(1)),
        Some(Stopped { cause: OwnerGone }),
    ] {
        assert_eq!(
            judged(&recorded, false, Some(EditorState::Ended)),
            Some(Stopped { cause: EditorGone }),
            "{recorded:?}"
        );
    }
    // 6: what the host recorded, also a code that is not 0 (the adapter failed then).
    for end in [
        exited(0),
        exited(1),
        exited(7),
        Stopped { cause: OwnerGone },
    ] {
        for &editor in alive {
            let recorded = Some(end.clone());
            assert_eq!(judged(&recorded, false, editor), recorded);
        }
    }
    // 7: nothing at all is a host that was lost.
    for &editor in alive {
        assert_eq!(judged(&None, false, editor), None);
    }
}

/// S-6 of DBG1_WC3B1_REVIEW_R1.md, N-2 of DBG1_WC3B2_REVIEW_R1.md, and DBG1_WC3_DESIGN.md 10.2 and
/// 10.3: a next generation is permitted only on a proof of the owner's own ledger about the job
/// before, made by the one deadline of the replacement, and only once the output before is known to
/// be taken completely. A host that has not ended keeps it from being proved, also once the job was
/// ended. The replacement keeps to the deadline that the end was given, whatever comes later (O-1 of
/// DBG1_WC3B3_REVIEW_R1.md), and an output that nobody said anything about is not complete (O-2).
#[test]
fn a_next_generation_is_permitted_only_on_a_proof_of_the_owner_in_time() {
    let _quiet = quiet();
    let fixture = Fixture::new();
    let ledger = Ledger::start().unwrap();
    let watch = |number: u32, account: &Account| {
        let binding = fixture.binding(number, &Nonce::random().unwrap());
        let same = SameAccount::admit(
            &fixture.session,
            adapter(number),
            account,
            Ok(account.clone()),
        );
        let job = Job::create(&binding.job()).unwrap();
        let watched = ledger.watch(job, binding, same.unwrap()).unwrap();
        fixture.number(number);
        (watched, fixture.lock(number))
    };
    let complete = || Output::Done(Finished::Complete);
    let account = account();

    // The host released its lock: the owner proves the end, and the next generation may start. The
    // proof goes on with the permission, for the record of the session.
    let (watched, lock) = watch(1, &account);
    let member = Member::start(watched.job(), &idle_program());
    let deadline = Deadline::after(REPLACEMENT_LIMIT);
    let ended = end_generation(complete(), &watched, &lock, deadline);
    assert!(ended.output.as_ref().is_some_and(Finished::is_complete));
    assert_eq!(ended.deadline, deadline);
    assert!(member.process.has_ended().unwrap());
    let replaced = replace(ended, watched.binding()).unwrap();
    assert_eq!(replaced.members(), 1);
    let proof = replaced.into_proof();
    assert_eq!(proof.binding(), watched.binding());
    assert_eq!(proof.members(), 1);

    // A host that holds its lock: the job is ended, but that settles nothing. All of it keeps to
    // the one deadline, not to 5 s for the host and more for the rest.
    let (watched, lock) = watch(2, &account);
    let member = Member::start(watched.job(), &idle_program());
    let host = FileLock::take(&lock).unwrap();
    let started = Instant::now();
    let deadline = Deadline::after(Duration::from_millis(300));
    let ended = end_generation(complete(), &watched, &lock, deadline);
    let took = started.elapsed();
    assert!(
        took >= Duration::from_millis(280) && took < Duration::from_secs(3),
        "{took:?}"
    );
    assert!(matches!(ended.job, EndOfJob::HostRuns), "{ended:?}");
    assert!(member.process.wait(LIMIT).unwrap());
    let error = replace(ended, watched.binding()).unwrap_err();
    assert!(error.contains("has not ended"), "{error}");
    drop(host);

    // Proved, but after the deadline: the processes are gone, but it permits nothing.
    let (watched, _) = watch(3, &account);
    let Settlement::Proven(proof) = watched.settle_late(&|| Ok(true), LIMIT) else {
        panic!("not proved");
    };
    assert!(!proof.is_in_time());
    let ended = Ended {
        output: Some(Finished::Complete),
        job: EndOfJob::Proved(proof),
        deadline: Deadline::after(LIMIT),
    };
    let error = replace(ended, watched.binding()).unwrap_err();
    assert!(error.contains("only after the limit"), "{error}");

    // Proved in time, but the permission would come after the deadline of the end. Nothing gives
    // the replacement a new one: what was ended keeps the one that the end was given. How long the
    // end takes depends on the whole system, so it gets ample time here, and that its moment has
    // come is put in afterwards instead of being waited for.
    let (watched, lock) = watch(4, &account);
    let deadline = Deadline::after(LIMIT);
    let ended = end_generation(complete(), &watched, &lock, deadline);
    assert!(
        matches!(&ended.job, EndOfJob::Proved(proof) if proof.is_in_time()),
        "{ended:?}"
    );
    assert_eq!(ended.deadline, deadline);
    let ended = Ended {
        deadline: Deadline::at_moment(Instant::now()),
        ..ended
    };
    let error = replace(ended, watched.binding()).unwrap_err();
    assert!(error.contains("has passed"), "{error}");

    // Output that was not taken completely, whether or not a pipe could be made again, and output
    // that nobody said anything about.
    let (watched, lock) = watch(5, &account);
    let lingering = Lingering::without_readers(vec![Stream::Stdout]);
    let ended = end_generation(
        Output::Done(Finished::Detached(lingering)),
        &watched,
        &lock,
        Deadline::after(LIMIT),
    );
    let error = replace(ended, watched.binding()).unwrap_err();
    assert!(error.contains("not taken completely"), "{error}");
    let (watched, lock) = watch(9, &account);
    let ended = end_generation(Output::Unknown, &watched, &lock, Deadline::after(LIMIT));
    assert!(ended.output.is_none());
    assert!(matches!(ended.job, EndOfJob::Proved(_)), "{ended:?}");
    let error = replace(ended, watched.binding()).unwrap_err();
    assert!(
        error.contains("not known to be taken completely"),
        "{error}"
    );

    // A proof about another job, or none.
    let (watched, lock) = watch(6, &account);
    let ended = end_generation(complete(), &watched, &lock, Deadline::after(LIMIT));
    let other = Binding {
        generation: ExecutionGeneration(7),
        ..watched.binding().clone()
    };
    let error = replace(ended, &other).unwrap_err();
    assert!(error.contains("not the owner's own"), "{error}");
    let unproven = Ended {
        output: Some(Finished::Complete),
        job: EndOfJob::Unproven {
            running: Vec::new(),
            unclear: vec!["a member could not be held".into()],
        },
        deadline: Deadline::after(LIMIT),
    };
    let error = replace(unproven, &other).unwrap_err();
    assert!(error.contains("a member could not be held"), "{error}");

    // A configuration that has not been verified.
    let (watched, lock) = watch(8, &elevated(&account));
    let ended = end_generation(complete(), &watched, &lock, Deadline::after(LIMIT));
    let error = replace(ended, watched.binding()).unwrap_err();
    assert!(error.contains("not been verified"), "{error}");
}

/// A later atc finds out that a job does not exist without keeping it alive, and does not take a
/// name that it may not open, or that another kind of object has, for one that does not exist.
#[test]
fn a_job_name_that_may_not_be_opened_is_not_one_that_does_not_exist() {
    use std::os::windows::io::{FromRawHandle as _, OwnedHandle};
    use windows_sys::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_INVALID_HANDLE};
    use windows_sys::Win32::System::Threading::CreateEventW;

    let session = SessionId::random().unwrap();
    let name = job_name(&session, adapter(1));
    assert!(!Job::exists(&name).unwrap());
    let job = Job::create(&name).unwrap();
    assert!(Job::exists(&name).unwrap());
    // It looked and let go: the job ends with the last handle of its maker.
    drop(job);
    assert!(!Job::exists(&name).unwrap());

    let denied = job_name(&session, adapter(2));
    let job = Job::create(&denied).unwrap();
    restrict(&job.handle(), Some(0));
    let error = Job::exists(&denied).unwrap_err();
    assert_eq!(error.raw_os_error(), Some(ERROR_ACCESS_DENIED as i32));

    let other = job_name(&session, adapter(3));
    let wide = other.encode_utf16().chain([0]).collect::<Vec<_>>();
    // SAFETY: plain system call with a valid name. A successful one returns an owned handle.
    let event = unsafe {
        let event = CreateEventW(std::ptr::null(), 1, 0, wide.as_ptr());
        assert!(!event.is_null());
        OwnedHandle::from_raw_handle(event)
    };
    let error = Job::exists(&other).unwrap_err();
    assert_eq!(error.raw_os_error(), Some(ERROR_INVALID_HANDLE as i32));
    drop(event);
}

/// DBG1_WC3_DESIGN.md 10.1: the owner removes its session only with the stop that publishing its
/// record gives, closes what it holds of it first, and releases its own locks only under the store
/// lock. A later atc removes one that it found stopped. Either removes the request with it.
#[test]
fn a_session_is_removed_only_once_it_is_known_to_have_stopped() {
    let _quiet = quiet();
    let account = account();
    let ledger = Ledger::start().unwrap();
    let fixture = Fixture::new();
    let binding = fixture.binding(1, &fixture.ran(1));
    let mut grants = Grants::new(&fixture.record());
    grants.enter(&binding).unwrap();
    let proofs = owner_proofs(&ledger, &account, std::slice::from_ref(&binding));
    let record = Reclaimed::new(grants.close(), proofs).unwrap();
    let request = format!("{}.json", fixture.session);
    fixture
        .store
        .requests
        .publish(&request, &json!({}))
        .unwrap();
    let directory = fixture.dir();
    let owner = FileLock::take(&directory.owner_lock()).unwrap();
    let files = FileLock::take(&directory.root.file(SessionDir::FILES_LOCK)).unwrap();
    let stop = record.publish(&directory).unwrap();

    // Without the store lock (here the wait for it is cancelled), nothing is removed, and the
    // session stays whole.
    {
        let directory = fixture.dir();
        let held = vec![FileLock::take(&fixture.lock(1)).unwrap()];
        let stop = Stop {
            session: fixture.session.clone(),
            why: Why::Proved,
        };
        let removed = remove_owned(&fixture.store, stop, directory, held, &|| true);
        assert!(matches!(removed, Err(Unremoved::Stayed(_))), "{removed:?}");
        assert!(
            fixture
                .store
                .sessions
                .contains(fixture.session.as_str())
                .unwrap()
        );
    }
    // The open directory and the locks of the owner do not keep it: they go first.
    remove_owned(&fixture.store, stop, directory, vec![owner, files], &|| {
        false
    })
    .unwrap();
    assert!(fixture.store.sessions.names().unwrap().is_empty());
    assert!(fixture.store.partial.names().unwrap().is_empty());
    assert!(!fixture.store.requests.contains(&request).unwrap());

    // A later atc removes one that it found stopped, and keeps one that it did not.
    let fixture = Fixture::new();
    let nonce = fixture.ran(1);
    let earlier = examine(&fixture.store, &fixture.session);
    unconfirmed(earlier, Recovery::Restart, "left no result");
    fixture.result(1, &fixture.proved(1, &nonce));
    let Earlier::Stopped(stop) = examine(&fixture.store, &fixture.session) else {
        panic!("not stopped");
    };
    assert_eq!(stop.why(), Why::ByHosts);
    remove_earlier(&fixture.store, stop).unwrap();
    assert!(fixture.store.sessions.names().unwrap().is_empty());
}
