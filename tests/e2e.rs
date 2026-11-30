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
