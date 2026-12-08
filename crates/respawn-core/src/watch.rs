//! Play-time state machine. Pure: feed it process snapshots and the clock, get events.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use crate::model::{Game, GameId};
use crate::pathutil;
use crate::playtime::Session;

/// Helper executables that live in game folders but are not the game.
const HELPER_EXES: &[&str] = &[
    "unitycrashhandler64.exe",
    "unitycrashhandler32.exe",
    "crashreportclient.exe",
    "easyanticheat.exe",
    "easyanticheat_eos.exe",
    "beservice.exe",
    "unins000.exe",
    "vc_redist.x64.exe",
    "vc_redist.x86.exe",
    "dxsetup.exe",
    "ue4prereqsetup_x64.exe",
    "crashpad_handler.exe",
];

#[derive(Clone, Debug, PartialEq)]
pub struct ProcInfo {
    pub pid: u32,
    pub exe: PathBuf,
}

#[derive(Clone, Debug, PartialEq)]
pub enum WatchEvent {
    Started {
        game: GameId,
        pid: u32,
    },
    /// `session` is `None` when the run was shorter than the minimum.
    Stopped {
        game: GameId,
        session: Option<Session>,
    },
    /// A watched exe name (see [`Tracker::watch_exe_names`]) appeared.
    AppStarted {
        exe_name: String,
    },
    AppStopped {
        exe_name: String,
    },
}

struct Run {
    start: u64,
    last_seen: u64,
    pid: u32,
    missing: u32,
}

pub struct Tracker {
    debounce_polls: u32,
    min_session_secs: u64,
    runs: HashMap<GameId, Run>,
    watched: HashSet<String>,
    /// Active watched exe names -> consecutive polls without it.
    apps: HashMap<String, u32>,
}

impl Default for Tracker {
    fn default() -> Self {
        Tracker::new(2, 30)
    }
}

struct GameKey {
    id: GameId,
    exe: Vec<String>,
    dir: Vec<String>,
}

impl Tracker {
    pub fn new(debounce_polls: u32, min_session_secs: u64) -> Self {
        Tracker {
            debounce_polls: debounce_polls.max(1),
            min_session_secs,
            runs: HashMap::new(),
            watched: HashSet::new(),
            apps: HashMap::new(),
        }
    }

    /// Exe file names (any case) to report as `AppStarted` / `AppStopped`. Names dropped from
    /// the set while running are reported stopped on the next `feed`.
    pub fn watch_exe_names(&mut self, names: HashSet<String>) {
        self.watched = names.into_iter().map(|n| n.to_lowercase()).collect();
    }

    /// Running games with their start time, oldest first.
    pub fn running(&self) -> Vec<(GameId, u64)> {
        let mut v: Vec<_> = self
            .runs
            .iter()
            .map(|(id, r)| (id.clone(), r.start))
            .collect();
        v.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
        v
    }

    pub fn is_running(&self, id: &GameId) -> bool {
        self.runs.contains_key(id)
    }

    /// Ends every run now, as if the games had stopped (shutdown).
    pub fn finish_all(&mut self, now: u64) -> Vec<WatchEvent> {
        let mut ids: Vec<GameId> = self.runs.keys().cloned().collect();
        ids.sort();
        let mut out = Vec::new();
        for id in ids {
            if let Some(r) = self.runs.remove(&id) {
                out.push(self.stopped(id, r, now));
            }
        }
        out
    }

    fn stopped(&self, game: GameId, r: Run, now: u64) -> WatchEvent {
        let end = r.last_seen.max(r.start).min(now.max(r.start));
        let session = (end - r.start >= self.min_session_secs).then(|| Session {
            game: game.clone(),
            start: r.start,
            end,
        });
        WatchEvent::Stopped { game, session }
    }

    pub fn feed(&mut self, now: u64, procs: &[ProcInfo], games: &[Game]) -> Vec<WatchEvent> {
        let mut events = Vec::new();

        // Game matching: each process goes to its best game (exact exe, else deepest folder).
        let keys: Vec<GameKey> = games
            .iter()
            .map(|g| GameKey {
                id: g.id.clone(),
                exe: g
                    .exe
                    .as_deref()
                    .map(pathutil::path_components)
                    .unwrap_or_default(),
                dir: g
                    .install_dir
                    .as_deref()
                    .map(pathutil::path_components)
                    .unwrap_or_default(),
            })
            .collect();
        let mut matched: HashMap<GameId, u32> = HashMap::new();
        for p in procs {
            let comps = pathutil::path_components(&p.exe);
            let Some(name) = comps.last() else { continue };
            if HELPER_EXES.contains(&name.as_str()) {
                continue;
            }
            let best = keys
                .iter()
                .filter_map(|k| {
                    if !k.exe.is_empty() && k.exe == comps {
                        Some((usize::MAX, k))
                    } else if pathutil::is_within(&comps, &k.dir) {
                        Some((k.dir.len(), k))
                    } else {
                        None
                    }
                })
                .max_by_key(|(score, _)| *score);
            if let Some((_, k)) = best {
                matched.entry(k.id.clone()).or_insert(p.pid);
            }
        }

        for g in games {
            let Some(&pid) = matched.get(&g.id) else {
                continue;
            };
            match self.runs.get_mut(&g.id) {
                Some(r) => {
                    r.last_seen = now;
                    r.pid = pid;
                    r.missing = 0;
                }
                None => {
                    self.runs.insert(
                        g.id.clone(),
                        Run {
                            start: now,
                            last_seen: now,
                            pid,
                            missing: 0,
                        },
                    );
                    events.push(WatchEvent::Started {
                        game: g.id.clone(),
                        pid,
                    });
                }
            }
        }
        let mut gone: Vec<GameId> = Vec::new();
        for (id, r) in self.runs.iter_mut() {
            if !matched.contains_key(id) {
                r.missing += 1;
                if r.missing >= self.debounce_polls {
                    gone.push(id.clone());
                }
            }
        }
        gone.sort();
        for id in gone {
            if let Some(r) = self.runs.remove(&id) {
                events.push(self.stopped(id, r, now));
            }
        }

        // Watched app names.
        let present: HashSet<String> = procs
            .iter()
            .map(|p| pathutil::file_name_lower(&p.exe))
            .filter(|n| self.watched.contains(n))
            .collect();
        let mut names: Vec<&String> = present.iter().collect();
        names.sort();
        for n in names {
            if self.apps.insert(n.clone(), 0).is_none() {
                events.push(WatchEvent::AppStarted {
                    exe_name: n.clone(),
                });
            }
        }
        let mut stopped_apps = Vec::new();
        for (n, missing) in self.apps.iter_mut() {
            if !self.watched.contains(n) {
                stopped_apps.push(n.clone());
            } else if !present.contains(n) {
                *missing += 1;
                if *missing >= self.debounce_polls {
                    stopped_apps.push(n.clone());
                }
            }
        }
        stopped_apps.sort();
        for n in stopped_apps {
            self.apps.remove(&n);
            events.push(WatchEvent::AppStopped { exe_name: n });
        }
        events
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Cover, Launch, Source};

    fn game(key: &str, dir: &str, exe: Option<&str>) -> Game {
        Game {
            id: GameId::new(Source::Steam, key),
            source: Source::Steam,
            title: key.into(),
            install_dir: Some(PathBuf::from(dir)),
            exe: exe.map(PathBuf::from),
            launch: Launch::Uri(String::new()),
            cover: Cover::default(),
            size_bytes: None,
        }
    }

    fn proc(pid: u32, exe: &str) -> ProcInfo {
        ProcInfo {
            pid,
            exe: PathBuf::from(exe),
        }
    }

    fn id(k: &str) -> GameId {
        GameId::new(Source::Steam, k)
    }

    #[test]
    fn start_debounce_and_session() {
        let g = [game("1", r"C:\Games\Foo", None)];
        let mut t = Tracker::new(2, 20);
        let p = [proc(7, r"C:\Games\Foo\bin\foo.exe")];
        assert_eq!(
            t.feed(100, &p, &g),
            [WatchEvent::Started {
                game: id("1"),
                pid: 7
            }]
        );
        assert!(t.feed(110, &p, &g).is_empty());
        assert!(t.feed(120, &[], &g).is_empty(), "first miss is debounced");
        assert!(t.feed(123, &p, &g).is_empty(), "back again, no restart");
        assert!(t.feed(130, &[], &g).is_empty());
        let ev = t.feed(133, &[], &g);
        assert_eq!(
            ev,
            [WatchEvent::Stopped {
                game: id("1"),
                session: Some(Session {
                    game: id("1"),
                    start: 100,
                    end: 123
                })
            }]
        );
        assert!(t.running().is_empty());
    }

    #[test]
    fn short_run_has_no_session() {
        let g = [game("1", "/g/foo", None)];
        let mut t = Tracker::new(1, 30);
        let p = [proc(1, "/g/foo/a.exe")];
        t.feed(100, &p, &g);
        t.feed(110, &p, &g);
        let ev = t.feed(120, &[], &g);
        assert_eq!(
            ev,
            [WatchEvent::Stopped {
                game: id("1"),
                session: None
            }]
        );
    }

    #[test]
    fn matches_by_component_not_prefix_case_insensitive() {
        let g = [game("1", r"C:\Games\Foo", None)];
        let mut t = Tracker::new(1, 0);
        assert!(
            t.feed(1, &[proc(1, r"C:\Games\FooBar\x.exe")], &g)
                .is_empty()
        );
        assert!(t.feed(2, &[proc(1, r"c:/games/foo")], &g).is_empty());
        assert_eq!(t.feed(3, &[proc(2, "c:/GAMES/foo/X.exe")], &g).len(), 1);
    }

    #[test]
    fn exact_exe_match_outside_install_dir() {
        let g = [game("1", r"C:\Games\Foo", Some(r"D:\Elsewhere\Foo.exe"))];
        let mut t = Tracker::new(1, 0);
        assert_eq!(t.feed(1, &[proc(5, r"d:\elsewhere\foo.EXE")], &g).len(), 1);
    }

    #[test]
    fn several_games_and_nested_dirs() {
        let g = [
            game("1", r"C:\Games", None),
            game("2", r"C:\Games\Two", None),
            game("3", r"C:\Other", None),
        ];
        let mut t = Tracker::new(1, 0);
        let ev = t.feed(
            1,
            &[proc(1, r"C:\Games\Two\two.exe"), proc(2, r"C:\Other\o.exe")],
            &g,
        );
        assert_eq!(
            ev,
            [
                WatchEvent::Started {
                    game: id("2"),
                    pid: 1
                },
                WatchEvent::Started {
                    game: id("3"),
                    pid: 2
                }
            ]
        );
        assert_eq!(t.running().len(), 2);
    }

    #[test]
    fn helpers_do_not_count() {
        let g = [game("1", r"C:\Games\Foo", None)];
        let mut t = Tracker::new(1, 0);
        let p = [
            proc(1, r"C:\Games\Foo\UnityCrashHandler64.exe"),
            proc(2, r"C:\Games\Foo\EasyAntiCheat.exe"),
        ];
        assert!(t.feed(1, &p, &g).is_empty());
    }

    #[test]
    fn game_removed_from_list_stops() {
        let g = [game("1", "/g/foo", None)];
        let mut t = Tracker::new(1, 0);
        t.feed(1, &[proc(1, "/g/foo/a")], &g);
        let ev = t.feed(5, &[proc(1, "/g/foo/a")], &[]);
        assert!(matches!(ev[0], WatchEvent::Stopped { .. }));
    }

    #[test]
    fn watched_apps() {
        let mut t = Tracker::new(2, 0);
        t.watch_exe_names(["Discord.exe".to_string()].into());
        let p = [proc(1, r"C:\x\discord.exe"), proc(2, r"C:\x\other.exe")];
        assert_eq!(
            t.feed(1, &p, &[]),
            [WatchEvent::AppStarted {
                exe_name: "discord.exe".into()
            }]
        );
        assert!(t.feed(2, &p, &[]).is_empty());
        assert!(t.feed(3, &[], &[]).is_empty());
        assert_eq!(
            t.feed(4, &[], &[]),
            [WatchEvent::AppStopped {
                exe_name: "discord.exe".into()
            }]
        );
        // Dropped from the watch set while running.
        t.feed(5, &p, &[]);
        t.watch_exe_names(HashSet::new());
        assert_eq!(
            t.feed(6, &p, &[]),
            [WatchEvent::AppStopped {
                exe_name: "discord.exe".into()
            }]
        );
    }

    #[test]
    fn finish_all_closes_runs() {
        let g = [game("1", "/g/foo", None)];
        let mut t = Tracker::new(2, 10);
        t.feed(100, &[proc(1, "/g/foo/a")], &g);
        t.feed(150, &[proc(1, "/g/foo/a")], &g);
        let ev = t.finish_all(160);
        assert_eq!(
            ev,
            [WatchEvent::Stopped {
                game: id("1"),
                session: Some(Session {
                    game: id("1"),
                    start: 100,
                    end: 150
                })
            }]
        );
    }
}
