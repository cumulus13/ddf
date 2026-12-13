//! End-to-end tests: build [`Options`], run them through [`App`] against a temp project.

use ddf::commands::{App, EXIT_CONFLICTS};
use ddf::config::Config;
use ddf::options::Options;
use ddf::testutil::TempDir;

const COMPOSE: &str = "\
services:
  web:
    image: nginx
    ports:
      - \"8080:80\"
    depends_on:
      - api
  api:
    build: ./api
    ports:
      - \"8080:3000\"
  db:
    image: postgres
    ports:
      - \"5432:5432\"
";

struct Project {
    dir: TempDir,
}

impl Project {
    fn new(compose: &str) -> Self {
        let dir = TempDir::new();
        dir.write("docker-compose.yml", compose);
        dir.write("api/Dockerfile", "FROM alpine\nENTRYPOINT [\"/entry.sh\"]\nCOPY entry.sh /entry.sh\n");
        dir.write("api/entry.sh", "#!/bin/sh\necho hi\n");
        Self { dir }
    }

    fn compose(&self) -> std::path::PathBuf {
        self.dir.path().join("docker-compose.yml")
    }

    fn app(&self, f: impl FnOnce(&mut Options)) -> App {
        let mut opts = Options { file: Some(self.compose()), ..Options::default() };
        f(&mut opts);
        let mut cfg = Config::default();
        cfg.backup.directory = self.dir.path().join("backups");
        cfg.cache.enabled = false;
        App::new(opts, cfg).expect("app")
    }

    fn text(&self) -> String {
        std::fs::read_to_string(self.compose()).unwrap()
    }

    fn backups(&self) -> usize {
        std::fs::read_dir(self.dir.path().join("backups")).map_or(0, Iterator::count)
    }
}

#[test]
fn scan_reports_duplicate_host_ports_with_exit_code_2() {
    let p = Project::new(COMPOSE);
    assert_eq!(p.app(|_| {}).run().unwrap(), EXIT_CONFLICTS);
}

#[test]
fn scan_is_clean_without_conflicts() {
    let p = Project::new("services:\n  a:\n    ports: ['1:1']\n  b:\n    ports: ['2:2']\n");
    assert_eq!(p.app(|_| {}).run().unwrap(), 0);
}

#[test]
fn read_only_commands_do_not_touch_the_file() {
    let p = Project::new(COMPOSE);
    let before = p.text();
    for f in [
        (|o: &mut Options| o.list_service_name = true) as fn(&mut Options),
        |o| o.list_port = true,
        |o| o.find = Some("5432".into()),
        |o| o.port = Some("8080".into()),
        |o| o.hostname = true,
        |o| o.volumes = true,
        |o| o.device = true,
        |o| {
            o.service = Some("web".into());
            o.detail = true;
        },
        |o| {
            o.service = Some("api".into());
            o.dockerfile = true;
            o.entrypoint = true;
        },
        |o| {
            o.service = Some("api".into());
            o.read_file = Some("entry.sh".into());
        },
        |o| o.json = true,
    ] {
        assert!(p.app(f).run().is_ok());
    }
    assert_eq!(p.text(), before);
    assert_eq!(p.backups(), 0);
}

#[test]
fn rename_updates_references_and_creates_a_backup() {
    let p = Project::new(COMPOSE);
    p.app(|o| {
        o.service = Some("api".into());
        o.rename_service = Some("backend".into());
    })
    .run()
    .unwrap();
    let t = p.text();
    assert!(t.contains("backend:"));
    assert!(!t.contains("  api:"));
    assert!(t.contains("- backend"), "depends_on reference updated:\n{t}");
    assert_eq!(p.backups(), 1);
}

#[test]
fn duplicate_creates_a_copy_after_the_source() {
    let p = Project::new(COMPOSE);
    p.app(|o| {
        o.service = Some("db".into());
        o.duplicate_service = Some("db2".into());
    })
    .run()
    .unwrap();
    let t = p.text();
    assert!(t.find("db2:").unwrap() > t.find("  db:").unwrap());
    assert_eq!(t.matches("postgres").count(), 2);
}

#[test]
fn duplicate_refuses_existing_name() {
    let p = Project::new(COMPOSE);
    let err = p
        .app(|o| {
            o.service = Some("db".into());
            o.duplicate_service = Some("web".into());
        })
        .run()
        .unwrap_err();
    assert!(err.to_string().contains("already exists"));
    assert_eq!(p.backups(), 0);
}

#[test]
fn set_dockerfile_expands_build_shorthand() {
    let p = Project::new(COMPOSE);
    p.app(|o| {
        o.service = Some("api".into());
        o.set_dockerfile = Some("Dockerfile.dev".into());
    })
    .run()
    .unwrap();
    let t = p.text();
    assert!(t.contains("Dockerfile.dev"), "{t}");
    assert!(t.contains("context"), "{t}");
}

#[test]
fn copy_dockerfile_to_other_service() {
    let p = Project::new("services:\n  api:\n    build: ./api\n  worker:\n    build: ./worker\n");
    p.app(|o| {
        o.service = Some("api".into());
        o.copy_dockerfile_to = Some("worker".into());
    })
    .run()
    .ok(); // asks for confirmation only when the target exists; here it does not
    let copied = std::fs::read_to_string(p.dir.path().join("worker/Dockerfile")).unwrap();
    assert!(copied.starts_with("FROM alpine"));
}

#[test]
fn missing_service_errors_clearly() {
    let p = Project::new(COMPOSE);
    let e = p
        .app(|o| {
            o.service = Some("nope".into());
            o.detail = true;
        })
        .run()
        .unwrap_err();
    assert_eq!(e.to_string(), "Service pattern 'nope' not found.");
}

#[test]
fn actions_requiring_a_service_fail_without_one() {
    let p = Project::new(COMPOSE);
    let e = p.app(|o| o.edit_service = true).run().unwrap_err();
    assert!(e.to_string().starts_with("No service name provided"));
}

#[test]
fn invalid_yaml_is_reported_not_overwritten() {
    let p = Project::new("services: [unclosed\n");
    assert!(App::new(Options { file: Some(p.compose()), ..Options::default() }, Config::default())
        .unwrap()
        .run()
        .is_err());
    assert_eq!(p.text(), "services: [unclosed\n");
}

// ---------------------------------------------------------------- multi-file projects

/// The layout from a real bug report: root includes hadi/compose.yml, which includes ../logging.yml.
fn include_project() -> Project {
    let dir = TempDir::new();
    dir.write(
        "docker-compose.yml",
        "include:\n  - hadi/compose.yml\nservices:\n  web:\n    image: nginx\n    ports: ['514:80']\n    depends_on: [hadi]\n",
    );
    dir.write(
        "logging.yml",
        "services:\n  syslog:\n    image: rsyslog\n    ports: ['514:514/udp', '9000:9000']\n",
    );
    dir.write(
        "hadi/compose.yml",
        "include:\n  - ../logging.yml\n\nservices:\n  hadi:\n    build: ./app\n    ports: ['9000:80']\n",
    );
    dir.write("hadi/app/Dockerfile", "FROM alpine\nCMD [\"x\"]\n");
    Project { dir }
}

#[test]
fn included_services_are_visible_to_every_command() {
    let p = include_project();
    for f in [
        (|o: &mut Options| o.list_service_name = true) as fn(&mut Options),
        |o| {
            o.service = Some("hadi".into());
            o.detail = true;
        },
        |o| {
            o.service = Some("hadi".into());
            o.dockerfile = true;
        },
        |o| o.list_port = true,
        |o| o.find = Some("9000".into()),
    ] {
        p.app(f).run().unwrap();
    }
}

#[test]
fn conflicts_are_found_across_included_files() {
    let p = include_project();
    // hadi (9000/tcp) vs syslog (9000/tcp); web 514/tcp vs syslog 514/udp is *not* a conflict
    assert_eq!(p.app(|_| {}).run().unwrap(), EXIT_CONFLICTS);
}

#[test]
fn edits_are_written_to_the_file_that_defines_the_service() {
    let p = include_project();
    p.app(|o| {
        o.service = Some("hadi".into());
        o.set_dockerfile = Some("Dockerfile.dev".into());
    })
    .run()
    .unwrap();
    let hadi = std::fs::read_to_string(p.dir.path().join("hadi/compose.yml")).unwrap();
    assert!(hadi.contains("Dockerfile.dev"), "{hadi}");
    let root = p.text();
    assert!(!root.contains("Dockerfile.dev"));
    assert!(root.contains("include"), "root keeps its include list:\n{root}");
}

#[test]
fn rename_updates_references_in_other_files() {
    let p = include_project();
    p.app(|o| {
        o.service = Some("hadi".into());
        o.rename_service = Some("hadi2".into());
    })
    .run()
    .unwrap();
    assert!(std::fs::read_to_string(p.dir.path().join("hadi/compose.yml")).unwrap().contains("hadi2:"));
    let root = p.text();
    assert!(root.contains("depends_on: [hadi2]"), "depends_on in the root file updated:\n{root}");
}

#[test]
fn renaming_to_a_name_defined_in_another_file_is_refused() {
    let p = include_project();
    let e = p
        .app(|o| {
            o.service = Some("hadi".into());
            o.rename_service = Some("syslog".into());
        })
        .run()
        .unwrap_err();
    assert!(e.to_string().contains("already exists"));
}

#[test]
fn interpolated_and_extended_ports_take_part_in_the_scan() {
    let dir = TempDir::new();
    dir.write(".env", "P=7000\n");
    dir.write(
        "c.yml",
        "services:\n  base:\n    ports: ['${P}:1']\n  a:\n    extends: base\n  b:\n    ports: ['${P:-1}:2']\n",
    );
    let p = Project { dir };
    let mut opts = Options { file: Some(p.dir.path().join("c.yml")), ..Options::default() };
    opts.json = true;
    let mut cfg = Config::default();
    cfg.backup.directory = p.dir.path().join("backups");
    cfg.cache.enabled = false;
    // base, a (inherits 7000) and b all publish 7000 -> conflicts
    assert_eq!(App::new(opts, cfg).unwrap().run().unwrap(), EXIT_CONFLICTS);
}

const ANCHORED: &str = "\
# gelf logging shared by every service
x-logging-gelf: &logging-gelf
  driver: gelf
  options:
    gelf-address: udp://222.222.222.5:12201
    tag: '{{.Name}}'

x-common: &common
  restart: unless-stopped # keep

services:
  web:
    <<: *common
    image: nginx
    logging: *logging-gelf
    depends_on: [api]
  api:
    <<: *common
    build: ./api
    logging: *logging-gelf
";

fn assert_anchors_untouched(t: &str) {
    for must in [
        "x-logging-gelf: &logging-gelf\n  driver: gelf\n  options:\n    gelf-address: udp://222.222.222.5:12201\n    tag: '{{.Name}}'\n",
        "    logging: *logging-gelf",
        "<<: *common",
        "x-common: &common",
        "# gelf logging shared by every service",
        "restart: unless-stopped # keep",
    ] {
        assert!(t.contains(must), "lost {must:?}:\n{t}");
    }
    assert!(t.matches("logging: *logging-gelf").count() >= 2);
}

#[test]
fn edits_never_expand_anchors_aliases_or_merge_keys() {
    let p = Project::new(ANCHORED);
    p.app(|o| {
        o.service = Some("api".into());
        o.rename_service = Some("backend".into());
    })
    .run()
    .unwrap();
    assert_anchors_untouched(&p.text());
    assert!(p.text().contains("depends_on: [backend]"), "{}", p.text());

    p.app(|o| {
        o.service = Some("web".into());
        o.duplicate_service = Some("web2".into());
    })
    .run()
    .unwrap();
    assert_anchors_untouched(&p.text());
    assert_eq!(p.text().matches("logging: *logging-gelf").count(), 3);

    p.app(|o| {
        o.service = Some("backend".into());
        o.set_dockerfile = Some("Dockerfile.dev".into());
    })
    .run()
    .unwrap();
    let t = p.text();
    assert_anchors_untouched(&t);
    assert!(t.contains("build:\n      context: ./api\n      dockerfile: Dockerfile.dev"), "{t}");
}

#[test]
fn a_noop_edit_path_leaves_the_file_byte_identical() {
    let p = Project::new(ANCHORED);
    let before = p.text();
    p.app(|o| {
        o.service = Some("web".into());
        o.copy_service = true;
    })
    .run()
    .ok();
    assert_eq!(p.text(), before);
}

#[cfg(unix)]
mod docker {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    /// A fake `docker-compose` that logs its arguments and behaves per `body`.
    fn fake(p: &Project, body: &str) -> (String, std::path::PathBuf) {
        let log = p.dir.path().join("calls.log");
        let script = p.dir.path().join("fake-compose");
        std::fs::write(&script, format!("#!/bin/sh\necho \"$@\" >> '{}'\n{body}\n", log.display())).unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        (script.display().to_string(), log)
    }

    fn calls(log: &std::path::Path) -> Vec<String> {
        std::fs::read_to_string(log).unwrap_or_default().lines().map(str::to_string).collect()
    }

    #[test]
    fn exec_tries_the_next_shell_only_when_one_is_missing() {
        let p = Project::new(COMPOSE);
        let (bin, log) = fake(
            &p,
            "case \"$*\" in *' fish') exit 127;; *' zsh') exit 126;; *' bash') exit 5;; esac; exit 0",
        );
        let code = p
            .app(|o| {
                o.service = Some("db".into());
                o.exec = true;
                o.composer_bin = Some(bin);
                o.user = Some("root".into());
            })
            .run()
            .unwrap();
        assert_eq!(code, 5, "the exit status of the session that ran is returned");
        let c = calls(&log);
        assert_eq!(c.len(), 3, "{c:?}");
        assert!(c[0].ends_with("exec -it -u root db fish"), "{c:?}");
        assert!(c[1].ends_with("exec -it -u root db zsh"), "{c:?}");
        assert!(c[2].ends_with("exec -it -u root db bash"), "{c:?}");
        assert!(c[0].contains("-f") && c[0].contains("docker-compose.yml"), "{c:?}");
    }

    #[test]
    fn extra_shells_come_first_and_failure_reports_all_missing() {
        let p = Project::new(COMPOSE);
        let (bin, log) = fake(&p, "exit 127");
        let e = p
            .app(|o| {
                o.service = Some("db".into());
                o.exec = true;
                o.composer_bin = Some(bin);
                o.shell = vec!["ash".into()];
            })
            .run()
            .unwrap_err()
            .to_string();
        assert!(e.contains("None of the shells"), "{e}");
        let c = calls(&log);
        assert!(c[0].ends_with(" db ash"), "{c:?}");
        assert_eq!(c.len(), 5, "ash + the four defaults: {c:?}");
    }

    #[test]
    fn exec_needs_a_service_and_a_known_one() {
        let p = Project::new(COMPOSE);
        assert!(p.app(|o| o.exec = true).run().is_err());
        let (bin, log) = fake(&p, "exit 0");
        let e = p
            .app(|o| {
                o.service = Some("dbb".into());
                o.exec = true;
                o.composer_bin = Some(bin);
            })
            .run()
            .unwrap_err()
            .to_string();
        assert!(e.contains("not found") && e.contains("Did you mean: db"), "{e}");
        assert!(calls(&log).is_empty(), "docker must not be called for an unknown service");
    }

    #[test]
    fn list_with_status_asks_docker_once() {
        let p = Project::new(COMPOSE);
        let (bin, log) = fake(&p, "case \"$*\" in *'ps --services --status running') printf 'web\\n';; esac");
        p.app(|o| {
            o.list_service_name = true;
            o.status = true;
            o.composer_bin = Some(bin);
        })
        .run()
        .unwrap();
        let c = calls(&log);
        assert_eq!(c.len(), 1, "{c:?}");
        assert!(c[0].ends_with("ps --services --status running"), "{c:?}");
    }
}

mod logs {
    use super::*;

    const SAMPLE: &str = "\
web-1  | 2026-12-13 05:06:01 INFO starting server
web-1  | Installing error-ex@1.3.2
web-1  | 10.0.0.1 - - [13/Dec/2026:05:06:01 +0700] \"GET /error.log HTTP/1.1\" 200 12
db-1   | 2026-12-13 05:06:02 ERROR connection lost
db-1   |   at pool.connect(pool.js:12)
web-1  | {\"level\":\"warn\",\"msg\":\"slow query\"}
";

    #[test]
    fn logs_file_is_classified_and_summarised() {
        let p = Project::new(COMPOSE);
        let f = p.dir.write("sample.log", SAMPLE);
        let code = p
            .app(|o| {
                o.logs_file = Some(f.display().to_string());
            })
            .run()
            .unwrap();
        assert_eq!(code, 0);
    }

    #[test]
    fn unknown_level_is_rejected_before_anything_runs() {
        let p = Project::new(COMPOSE);
        let f = p.dir.write("sample.log", SAMPLE);
        let e = p
            .app(|o| {
                o.logs_file = Some(f.display().to_string());
                o.level = Some("loud".into());
            })
            .run()
            .unwrap_err()
            .to_string();
        assert!(e.contains("Unknown level"), "{e}");
    }

    #[test]
    fn missing_log_file_is_a_clear_error() {
        let p = Project::new(COMPOSE);
        let e = p
            .app(|o| o.logs_file = Some(p.dir.path().join("nope.log").display().to_string()))
            .run()
            .unwrap_err()
            .to_string();
        assert!(e.contains("opening"), "{e}");
    }

    #[cfg(unix)]
    #[test]
    fn docker_logs_get_the_right_arguments() {
        use std::os::unix::fs::PermissionsExt;
        let p = Project::new(COMPOSE);
        let log = p.dir.path().join("calls.log");
        let script = p.dir.path().join("fake-compose");
        std::fs::write(
            &script,
            format!("#!/bin/sh\necho \"$@\" >> '{}'\ncat <<'EOF'\n{SAMPLE}EOF\n", log.display()),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let bin = script.display().to_string();
        let code = p
            .app(|o| {
                o.logs = true;
                o.service = Some("db".into());
                o.tail = Some("20".into());
                o.since = Some("10m".into());
                o.composer_bin = Some(bin.clone());
            })
            .run()
            .unwrap();
        assert_eq!(code, 0);
        let calls = std::fs::read_to_string(&log).unwrap();
        assert!(calls.contains("logs --no-color --tail 20 --since 10m db"), "{calls}");
        // all services: no service arguments, default tail
        let log2 = std::fs::read_to_string(&log).unwrap().lines().count();
        p.app(|o| {
            o.logs = true;
            o.composer_bin = Some(bin.clone());
        })
        .run()
        .unwrap();
        let calls = std::fs::read_to_string(&log).unwrap();
        assert_eq!(calls.lines().count(), log2 + 1);
        assert!(calls.lines().last().unwrap().ends_with("logs --no-color --tail 100"), "{calls}");
        // unknown service never reaches docker
        let e = p
            .app(|o| {
                o.logs = true;
                o.service = Some("dbb".into());
                o.composer_bin = Some(bin);
            })
            .run()
            .unwrap_err()
            .to_string();
        assert!(e.contains("Did you mean: db"), "{e}");
        assert_eq!(std::fs::read_to_string(&log).unwrap().lines().count(), log2 + 1);
    }
}
