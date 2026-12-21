//! End-to-end document diffs: JSON, YAML, TOML, Markdown and SQL must produce real
//! semantic changes, hunks and honest degraded coverage rather than silence.

use cdiff_core::model::{Language, ParseQuality};
use cdiff_core::pipeline::build_response;
use cdiff_core::schema::{ChangeType, FileRole, Options};
use cdiff_lang::parse;

fn diff(language: Language, old: &str, new: &str, path: &str) -> cdiff_core::schema::DiffResponse {
    let old_unit = parse(language, path, old);
    let new_unit = parse(language, path, new);
    build_response(
        &old_unit,
        &new_unit,
        old,
        new,
        &Options::default(),
        Default::default(),
    )
}

#[test]
fn document_extensions_are_detected() {
    assert_eq!(
        Language::from_extension("package.json"),
        Some(Language::Json)
    );
    assert_eq!(
        Language::from_extension("tsconfig.jsonc"),
        Some(Language::Json)
    );
    assert_eq!(Language::from_extension("config.yml"), Some(Language::Yaml));
    assert_eq!(
        Language::from_extension("notes.md"),
        Some(Language::Markdown)
    );
    assert_eq!(
        Language::from_extension("001_init.sql"),
        Some(Language::Sql)
    );
}

#[test]
fn json_reports_key_add_modify_rename_without_parent_noise() {
    let old = r#"{
  "name": "api",
  "version": 1,
  "limits": { "cpu": 1 },
  "same": "v"
}
"#;
    let new = r#"{
  "name": "api",
  "version": 2,
  "limits": { "cpu": 2 },
  "renamed": "v",
  "added": true
}
"#;
    let response = diff(Language::Json, old, new, "config.json");
    let names: Vec<_> = response
        .changes
        .iter()
        .map(|change| (change.kind, change.name.as_str()))
        .collect();
    assert!(
        names.contains(&(ChangeType::Modify, "version")),
        "{names:?}"
    );
    assert!(names.contains(&(ChangeType::Modify, "cpu")), "{names:?}");
    assert!(
        names.contains(&(ChangeType::Rename, "renamed")),
        "{names:?}"
    );
    assert!(names.contains(&(ChangeType::Add, "added")), "{names:?}");
    assert!(
        !names.iter().any(|(_, name)| *name == "limits"),
        "container keys must not duplicate child changes: {names:?}"
    );
    assert!(
        response
            .changes
            .iter()
            .any(|change| !change.hunks.is_empty()),
        "snippets should be attached: {:?}",
        response.changes
    );
}

#[test]
fn yaml_reports_nested_value_and_key_changes() {
    let old = "service:\n  replicas: 2\n  image: api:v1\n  legacy: true\n";
    let new = "service:\n  replicas: 3\n  image: api:v2\n  current: true\n";
    let response = diff(Language::Yaml, old, new, "deploy.yaml");
    let names: Vec<_> = response
        .changes
        .iter()
        .map(|change| (change.kind, change.name.as_str()))
        .collect();
    assert!(
        names.contains(&(ChangeType::Modify, "replicas")),
        "{names:?}"
    );
    assert!(names.contains(&(ChangeType::Modify, "image")), "{names:?}");
    assert!(
        names.contains(&(ChangeType::Rename, "current")),
        "{names:?}"
    );
}

#[test]
fn markdown_reports_section_edits_and_heading_renames() {
    let old = "# Guide\n\nIntro.\n\n## Install\n\nRun cargo.\n\n## Usage\n\nUse it.\n";
    let new =
        "# Guide\n\nIntro two.\n\n## Install\n\nRun the installer.\n\n## Usage guide\n\nUse it.\n";
    let response = diff(Language::Markdown, old, new, "README.md");
    let names: Vec<_> = response
        .changes
        .iter()
        .map(|change| (change.kind, change.name.as_str()))
        .collect();
    assert!(names.contains(&(ChangeType::Modify, "Guide")), "{names:?}");
    assert!(
        names.contains(&(ChangeType::Modify, "Install")),
        "{names:?}"
    );
    assert!(
        names.contains(&(ChangeType::Rename, "Usage guide")),
        "{names:?}"
    );
    assert_ne!(
        response.risk.level,
        cdiff_core::schema::RiskLevel::High,
        "a docs heading change is not a breaking code API change: {:?}",
        response.risk
    );
}

#[test]
fn sql_reports_column_and_index_additions() {
    let old = "CREATE TABLE users (\n  id SERIAL PRIMARY KEY,\n  email TEXT NOT NULL\n);\nCREATE INDEX idx_users_email ON users (email);\n";
    let new = "CREATE TABLE users (\n  id SERIAL PRIMARY KEY,\n  email TEXT NOT NULL,\n  created_at TIMESTAMPTZ\n);\nCREATE INDEX idx_users_email ON users (email);\nCREATE INDEX idx_users_created ON users (created_at);\n";
    let response = diff(Language::Sql, old, new, "001_users.sql");
    let names: Vec<_> = response
        .changes
        .iter()
        .map(|change| (change.kind, change.name.as_str()))
        .collect();
    assert_eq!(
        names,
        vec![
            (ChangeType::Add, "created_at"),
            (ChangeType::Add, "idx_users_created")
        ],
        "{names:?}"
    );
}

#[test]
fn invalid_json_is_degraded_and_never_silently_empty() {
    let old = "{\"a\": 1}\n";
    let new = "{\"a\": 1\n";
    let old_unit = parse(Language::Json, "broken.json", old);
    assert_eq!(old_unit.parse_quality, ParseQuality::Ok);
    let response = diff(Language::Json, old, new, "broken.json");
    assert_eq!(response.coverage.files_degraded, 1);
    assert!(
        response
            .warnings
            .iter()
            .any(|warning| warning.code == "parse_degraded"),
        "{:?}",
        response.warnings
    );
    assert_eq!(
        response.changes.len(),
        1,
        "a malformed document is one whole-document change: {:?}",
        response.changes
    );
    let change = &response.changes[0];
    assert_eq!(change.name, "document");
    assert_eq!(change.kind, ChangeType::Modify);
    assert_eq!(
        change.attributes.get("breaking").and_then(|v| v.as_bool()),
        Some(false)
    );
    assert_eq!(response.counts.breaking, 0);
}

#[test]
fn malformed_json_does_not_report_old_keys_as_breaking_removals() {
    let old = "{\n  \"name\": \"app\",\n  \"age\": 3,\n  \"debug\": true\n}\n";
    let new = "{\n  \"name\": \"app\",\n  \"age\": 3,\n  \"debug\": true\n";
    let response = diff(Language::Json, old, new, "truncated.json");
    let names: Vec<_> = response
        .changes
        .iter()
        .map(|change| (change.kind, change.name.as_str()))
        .collect();
    assert_eq!(
        names,
        vec![(ChangeType::Modify, "document")],
        "degraded parses collapse to one document change: {names:?}"
    );
    assert_eq!(response.counts.remove, 0);
    assert_eq!(response.counts.breaking, 0);
    assert!(
        response.changes[0]
            .evidence
            .iter()
            .any(|evidence| evidence == "whole_document"),
        "{:?}",
        response.changes[0].evidence
    );
}

#[test]
fn trailing_json_content_is_one_whole_document_change() {
    let old = "{\n  \"name\": \"app\",\n  \"age\": 3\n}\n";
    let new = "{\n  \"name\": \"app\",\n  \"age\": 3\n}\n{\"trailing\": true}\n";
    let response = diff(Language::Json, old, new, "package.json");
    assert_eq!(response.coverage.files_degraded, 1);
    let names: Vec<_> = response
        .changes
        .iter()
        .map(|change| (change.kind, change.name.as_str()))
        .collect();
    assert_eq!(names, vec![(ChangeType::Modify, "document")], "{names:?}");
    assert_eq!(response.counts.breaking, 0);
}

#[test]
fn jsonc_comments_are_supported_without_losing_key_changes() {
    let old = "{\n  // build config\n  \"strict\": true\n}\n";
    let new = "{\n  // build config\n  /* stricter */\n  \"strict\": true,\n  \"target\": \"es2022\"\n}\n";
    let old_unit = parse(Language::Json, "tsconfig.jsonc", old);
    assert_eq!(old_unit.parse_quality, ParseQuality::Ok);
    let response = diff(Language::Json, old, new, "tsconfig.jsonc");
    assert_eq!(response.coverage.files_degraded, 0);
    assert!(
        response
            .changes
            .iter()
            .any(|change| change.kind == ChangeType::Add && change.name == "target"),
        "{:?}",
        response.changes
    );
}

#[test]
fn sql_drop_and_alter_actions_are_named_as_operations() {
    let old = "CREATE TABLE users (\n  id SERIAL PRIMARY KEY,\n  email TEXT\n);\n";
    let new = "CREATE TABLE users (\n  id SERIAL PRIMARY KEY,\n  email TEXT\n);\nALTER TABLE users DROP COLUMN email;\nALTER TABLE users ALTER COLUMN id TYPE BIGINT;\n";
    let response = diff(Language::Sql, old, new, "002_users.sql");
    let names: Vec<_> = response
        .changes
        .iter()
        .map(|change| change.name.as_str())
        .collect();
    assert!(names.contains(&"drop_column:email"), "{names:?}");
    assert!(names.contains(&"alter_column:id"), "{names:?}");
}

#[test]
fn sql_dollar_quoted_string_case_is_a_real_change() {
    let old = "CREATE FUNCTION label() RETURNS text AS $$ SELECT 'ABC' $$ LANGUAGE sql;\n";
    let new = "CREATE FUNCTION label() RETURNS text AS $$ SELECT 'abc' $$ LANGUAGE sql;\n";
    let response = diff(Language::Sql, old, new, "003_label.sql");
    assert_eq!(response.changes.len(), 1, "{:?}", response.changes);
    assert_eq!(response.changes[0].kind, ChangeType::Modify);
    assert_eq!(response.changes[0].name, "label");
}

#[test]
fn deeply_nested_json_is_degraded_not_a_stack_overflow() {
    let source = "[".repeat(1_000);
    let unit = parse(Language::Json, "deep.json", &source);
    assert_eq!(unit.parse_quality, ParseQuality::Degraded);
    assert!(!unit.warnings.is_empty());
}

#[test]
fn json_trailing_content_is_degraded() {
    let source = "{\"a\": 1} this is not json\n";
    let unit = parse(Language::Json, "bad.json", source);
    assert_eq!(unit.parse_quality, ParseQuality::Degraded);
    assert!(unit
        .warnings
        .iter()
        .any(|warning| warning.contains("trailing")));
}

#[test]
fn jsonc_trailing_commas_are_tolerated() {
    let source = "{\"a\": 1,}\n";
    let unit = parse(Language::Json, "tsconfig.jsonc", source);
    assert_eq!(unit.parse_quality, ParseQuality::Ok);
}

#[test]
fn dbmate_up_and_down_sections_are_branch_scoped() {
    let old = "-- migrate:up\nCREATE TABLE users (\n  id serial PRIMARY KEY,\n  email text NOT NULL\n);\n\n-- migrate:down\nDROP TABLE users;\n";
    let new = "-- migrate:up\nCREATE TABLE users (\n  id serial PRIMARY KEY,\n  email text NOT NULL,\n  created_at timestamptz\n);\nCREATE UNIQUE INDEX users_email_idx ON users (email);\n\n-- migrate:down\nDROP INDEX users_email_idx;\nALTER TABLE users DROP COLUMN created_at;\nDROP TABLE users;\n";
    let response = diff(Language::Sql, old, new, "20240101_add_users.sql");
    let by_name = |name: &str| {
        response
            .changes
            .iter()
            .find(|change| change.name == name)
            .unwrap_or_else(|| panic!("missing {name}: {:?}", response.changes))
    };
    assert_eq!(
        by_name("created_at")
            .new
            .as_ref()
            .unwrap()
            .branch
            .as_deref(),
        Some("migrate:up")
    );
    assert_eq!(
        by_name("users_email_idx")
            .new
            .as_ref()
            .unwrap()
            .branch
            .as_deref(),
        Some("migrate:up")
    );
    assert_eq!(
        by_name("drop_column:created_at")
            .new
            .as_ref()
            .unwrap()
            .branch
            .as_deref(),
        Some("migrate:down")
    );
}

#[test]
fn prisma_constraints_and_alter_table_actions_are_classified() {
    let old = "-- CreateTable\nCREATE TABLE \"User\" (\n    \"id\" TEXT NOT NULL,\n    CONSTRAINT \"User_pkey\" PRIMARY KEY (\"id\")\n);\n";
    let new = "-- CreateTable\nCREATE TABLE \"User\" (\n    \"id\" TEXT NOT NULL,\n    \"email\" TEXT NOT NULL,\n    CONSTRAINT \"User_pkey\" PRIMARY KEY (\"id\", \"email\")\n);\n\n-- AddForeignKey\nALTER TABLE \"Post\" ADD CONSTRAINT \"Post_authorId_fkey\" FOREIGN KEY (\"authorId\") REFERENCES \"User\"(\"id\") ON DELETE RESTRICT ON UPDATE CASCADE;\n";
    let response = diff(Language::Sql, old, new, "20240101_init.sql");
    let names: Vec<_> = response
        .changes
        .iter()
        .map(|change| (change.kind, change.name.as_str()))
        .collect();
    assert!(
        names.contains(&(ChangeType::Modify, "constraint:User_pkey")),
        "{names:?}"
    );
    assert!(
        names.contains(&(ChangeType::Add, "constraint:Post_authorId_fkey")),
        "{names:?}"
    );
    assert!(
        !names.iter().any(|(_, name)| *name == "CONSTRAINT"),
        "the generic ALTER TABLE ADD branch must not create a field named CONSTRAINT: {names:?}"
    );
    let fk = response
        .changes
        .iter()
        .find(|change| change.name == "constraint:Post_authorId_fkey")
        .unwrap();
    assert_eq!(fk.new.as_ref().unwrap().range.start_line, 9);
}

#[test]
fn psql_meta_commands_and_copy_payloads_are_ignored() {
    assert_eq!(
        Language::from_extension("migration.psql"),
        Some(Language::Sql)
    );
    let old = "\\set ON_ERROR_STOP on\nBEGIN;\nCREATE TABLE users (id serial PRIMARY KEY, email text);\nCOPY users (email) FROM stdin;\na@example.com\n\\.\n\\dt\nCOMMIT;\n";
    let new = "\\set ON_ERROR_STOP on\nBEGIN;\nCREATE TABLE users (id serial PRIMARY KEY, email text, created_at timestamptz);\nCOPY users (email) FROM stdin;\nb@example.com\n\\.\n\\dt\nCOMMIT;\n";
    let response = diff(Language::Sql, old, new, "seed.psql");
    assert_eq!(
        response
            .changes
            .iter()
            .map(|change| change.name.as_str())
            .collect::<Vec<_>>(),
        vec!["created_at"]
    );
    assert!(
        !response
            .changes
            .iter()
            .any(|change| change.name.contains("@example")),
        "{:?}",
        response.changes
    );
}

#[test]
fn toml_tables_and_keys_report_add_modify_remove() {
    assert_eq!(Language::from_extension("Cargo.toml"), Some(Language::Toml));
    let old = "[server]\nhost = \"127.0.0.1\"\nport = 8080\n\n[logging]\nlevel = \"info\"\nformat = \"text\"\n";
    let new =
        "[server]\nhost = \"0.0.0.0\"\nport = 8080\ntimeout = 30\n\n[logging]\nlevel = \"debug\"\n";
    let response = diff(Language::Toml, old, new, "config.toml");
    let names: Vec<_> = response
        .changes
        .iter()
        .map(|change| (change.kind, change.name.as_str()))
        .collect();
    assert!(names.contains(&(ChangeType::Modify, "host")), "{names:?}");
    assert!(names.contains(&(ChangeType::Add, "timeout")), "{names:?}");
    assert!(names.contains(&(ChangeType::Modify, "level")), "{names:?}");
    assert!(names.contains(&(ChangeType::Remove, "format")), "{names:?}");
    assert!(
        !names.iter().any(|(_, name)| *name == "server"),
        "table containers must not duplicate child changes: {names:?}"
    );
    assert!(
        response
            .changes
            .iter()
            .all(|change| change.role == Some(FileRole::Config)),
        "{:?}",
        response.changes
    );
}

#[test]
fn document_changes_carry_file_roles() {
    let old = "# Title\n\nold body\n";
    let new = "# Title\n\nnew body\n";
    let response = diff(Language::Markdown, old, new, "README.md");
    assert!(!response.changes.is_empty());
    assert!(response
        .changes
        .iter()
        .all(|change| change.role == Some(FileRole::Docs)));
}

#[test]
fn toml_multiline_values_quoted_keys_and_comments_are_handled() {
    let old = "[build]\nports = [\n  80,\n  443,\n]\n\"cert-file\" = \"/etc/a.pem\"\nnotes = \"\"\"\nhello # not a comment\n\"\"\"\n";
    let new = "[build]\nports = [\n  80,\n  8443,\n]\n\"cert-file\" = \"/etc/b.pem\"\nnotes = \"\"\"\nhello # not a comment\n\"\"\"\n";
    let response = diff(Language::Toml, old, new, "build.toml");
    let names: Vec<_> = response
        .changes
        .iter()
        .map(|change| (change.kind, change.name.as_str()))
        .collect();
    assert!(names.contains(&(ChangeType::Modify, "ports")), "{names:?}");
    assert!(
        names.contains(&(ChangeType::Modify, "cert-file")),
        "{names:?}"
    );
    assert!(
        !response.changes.iter().any(|change| change.name == "notes"),
        "a multi-line string with a `#` inside must not be truncated into a change: {names:?}"
    );

    let reformatted = diff(
        Language::Toml,
        old,
        "# reformatted\n[build]\n\"cert-file\" = \"/etc/a.pem\"\nnotes = \"\"\"\nhello # not a comment\n\"\"\"\nports = [ 80, 443 ]\n",
        "build.toml",
    );
    assert!(
        reformatted.changes.is_empty(),
        "formatting-only TOML must be a no-op: {:?}",
        reformatted.changes
    );
}

#[test]
fn toml_array_tables_keep_entries_distinct() {
    let old =
        "[[products]]\nname = \"hammer\"\nsku = 1\n\n[[products]]\nname = \"nail\"\nsku = 2\n";
    let new =
        "[[products]]\nname = \"hammer\"\nsku = 1\n\n[[products]]\nname = \"screw\"\nsku = 2\n";
    let response = diff(Language::Toml, old, new, "catalog.toml");
    assert_eq!(
        response
            .changes
            .iter()
            .map(|change| (change.kind, change.name.as_str()))
            .collect::<Vec<_>>(),
        vec![(ChangeType::Modify, "name")],
        "{:?}",
        response.changes
    );
}

#[test]
fn toml_comments_inside_arrays_do_not_close_the_value() {
    let old = "ports = [\n  80, # ] is not a closing bracket\n  443,\n]\nname = \"a\"\n";
    let new = "ports = [\n  80, # ] is not a closing bracket\n  8443,\n]\nname = \"a\"\n";
    let response = diff(Language::Toml, old, new, "ports.toml");
    assert_eq!(
        response
            .changes
            .iter()
            .map(|change| (change.kind, change.name.as_str()))
            .collect::<Vec<_>>(),
        vec![(ChangeType::Modify, "ports")],
        "{:?}",
        response.changes
    );
}

#[test]
fn prisma_schema_detects_models_fields_enums_and_indexes() {
    let old = r#"datasource db {
  provider = "postgresql"
  url      = env("DATABASE_URL")
}

model User {
  id    String @id @default(cuid())
  email String @unique
  name  String?
  posts Post[]

  @@index([email])
  @@map("users")
}

enum Role {
  USER
  ADMIN
}

type Address {
  street String
}
"#;
    let new = r#"datasource db {
  provider = "postgresql"
  url      = env("POSTGRES_URL")
}

model User {
  id        String @id @default(cuid())
  email     String @unique
  fullName  String?
  posts     Post[]
  createdAt DateTime @default(now())

  @@index([email])
  @@index([createdAt])
  @@map("users")
}

enum Role {
  USER
  ADMIN
  OWNER
}

type Address {
  street String
  city   String
}
"#;
    let response = diff(Language::Prisma, old, new, "prisma/schema.prisma");
    let names: Vec<_> = response
        .changes
        .iter()
        .map(|change| (change.kind, change.name.as_str()))
        .collect();
    assert!(
        names.contains(&(ChangeType::Rename, "fullName")),
        "{names:?}"
    );
    assert!(names.contains(&(ChangeType::Add, "createdAt")), "{names:?}");
    assert!(names.contains(&(ChangeType::Add, "OWNER")), "{names:?}");
    assert!(names.contains(&(ChangeType::Add, "city")), "{names:?}");
    assert!(
        names
            .iter()
            .any(|(_, name)| name.contains("@@index([createdAt])")),
        "{names:?}"
    );
    assert!(
        response
            .changes
            .iter()
            .any(|change| change.name == "db" && change.kind == ChangeType::Modify),
        "datasource body change: {:?}",
        response.changes
    );
}

#[test]
fn prisma_model_and_enum_blocks_are_represented() {
    let unit = parse(
        Language::Prisma,
        "schema.prisma",
        "model User {\n  id String @id\n}\nenum Role {\n  USER\n  ADMIN\n}\n",
    );
    let user = unit
        .symbols
        .iter()
        .find(|symbol| symbol.name == "User")
        .unwrap();
    assert_eq!(user.kind, cdiff_core::model::SymbolKind::Struct);
    assert!(unit
        .symbols
        .iter()
        .any(|symbol| symbol.name == "id" && symbol.qualified_name == "User.id"));
    let role = unit
        .symbols
        .iter()
        .find(|symbol| symbol.name == "Role")
        .unwrap();
    assert_eq!(role.kind, cdiff_core::model::SymbolKind::Enum);
    assert!(unit
        .symbols
        .iter()
        .any(|symbol| symbol.name == "ADMIN" && symbol.qualified_name == "Role.ADMIN"));
}
