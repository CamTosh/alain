use cdiff_core::model::Language;
use cdiff_core::schema::{ChangeType, FileChangeType, Options};
use cdiff_core::{diff_symbols, diff_units, MatchContext};

fn parse(language: Language, path: &str, source: &str) -> cdiff_core::FileUnit {
    cdiff_lang::parse(language, path, source)
}

#[test]
fn formatting_and_comments_are_noise() {
    let old = r#"
export function add(a: number, b: number): number {
  return a + b;
}
"#;
    let new = r#"
export function add(
  a: number,
  b: number,
): number {
  // this comment must not count
  return a + b;
}
"#;
    let old = parse(Language::TypeScript, "add.ts", old);
    let new = parse(Language::TypeScript, "add.ts", new);
    let result = diff_units(&old, &new, &Options::default());
    assert!(result.changes.is_empty(), "{:?}", result.changes);
}

#[test]
fn detects_function_rename() {
    let old = r#"
export async function fetchUser(id: string): Promise<User> {
  const user = await db.users.find(id);
  return user;
}
"#;
    let new = r#"
export async function getUser(id: string): Promise<User> {
  const user = await db.users.find(id);
  return user;
}
"#;
    let old = parse(Language::TypeScript, "api.ts", old);
    let new = parse(Language::TypeScript, "api.ts", new);
    let result = diff_units(&old, &new, &Options::default());
    assert_eq!(result.changes.len(), 1);
    let change = &result.changes[0];
    assert_eq!(change.kind, ChangeType::Rename);
    assert_eq!(change.name, "getUser");
    assert_eq!(change.old.as_ref().unwrap().qualified_name, "fetchUser");
}

#[test]
fn detects_cross_file_move() {
    let old = parse(
        Language::TypeScript,
        "utils.ts",
        r#"
export function validateEmail(email: string): boolean {
  return email.includes("@") && email.length > 2;
}
"#,
    );
    let new = parse(
        Language::TypeScript,
        "auth.ts",
        r#"
export function validateEmail(email: string): boolean {
  return email.includes("@") && email.length > 2;
}
"#,
    );
    let result = diff_symbols(
        &old.symbols,
        &new.symbols,
        &Options::default(),
        &MatchContext::default(),
    );
    assert_eq!(result.changes.len(), 1);
    let change = &result.changes[0];
    assert_eq!(change.kind, ChangeType::Move);
    assert_eq!(change.old.as_ref().unwrap().file, "utils.ts");
    assert_eq!(change.new.as_ref().unwrap().file, "auth.ts");
}

#[test]
fn collapses_symbols_into_file_move() {
    let source = r#"
export function validateEmail(email: string): boolean {
  return email.includes("@") && email.length > 2;
}

export function formatDate(date: Date): string {
  return date.toISOString();
}
"#;
    let old = parse(Language::TypeScript, "utils.ts", source);
    let new = parse(Language::TypeScript, "auth.ts", source);
    let result = diff_units(&old, &new, &Options::default());
    assert!(result.changes.is_empty(), "{:?}", result.changes);
    assert_eq!(result.file_changes.len(), 1);
    assert_eq!(result.file_changes[0].kind, FileChangeType::Rename);
    assert_eq!(result.file_changes[0].old_path.as_deref(), Some("utils.ts"));
    assert_eq!(result.file_changes[0].new_path.as_deref(), Some("auth.ts"));
}

#[test]
fn rename_propagates_to_callers() {
    let old = parse(
        Language::TypeScript,
        "api.ts",
        r#"
export function fetchUser(id: string): User {
  return db.users.find(id);
}

export function login(id: string): User {
  return fetchUser(id);
}
"#,
    );
    let new = parse(
        Language::TypeScript,
        "api.ts",
        r#"
export function getUser(id: string): User {
  return db.users.find(id);
}

export function login(id: string): User {
  return getUser(id);
}
"#,
    );
    let result = diff_units(&old, &new, &Options::default());
    assert_eq!(result.changes.len(), 1, "{:?}", result.changes);
    assert_eq!(result.changes[0].kind, ChangeType::Rename);
    assert_eq!(result.changes[0].name, "getUser");
}

#[test]
fn class_rename_collapses_method_moves() {
    let old = parse(
        Language::TypeScript,
        "auth.ts",
        r#"
export class OldAuth {
  login(email: string): boolean {
    return this.backend.login(email);
  }
}
"#,
    );
    let new = parse(
        Language::TypeScript,
        "auth.ts",
        r#"
export class NewAuth {
  login(email: string): boolean {
    return this.backend.login(email);
  }
}
"#,
    );
    let result = diff_units(&old, &new, &Options::default());
    assert_eq!(result.changes.len(), 1, "{:?}", result.changes);
    assert_eq!(result.changes[0].kind, ChangeType::Rename);
    assert_eq!(result.changes[0].name, "NewAuth");
}

#[test]
fn move_and_modify_is_one_change() {
    let old = parse(
        Language::TypeScript,
        "utils.ts",
        r#"
export function parseValue(value: string): number {
  return Number(value);
}
"#,
    );
    let new = parse(
        Language::TypeScript,
        "values.ts",
        r#"
export function parseValue(value: string): number {
  return Number.parseInt(value, 10);
}
"#,
    );
    let result = diff_symbols(
        &old.symbols,
        &new.symbols,
        &Options::default(),
        &MatchContext::default(),
    );
    assert_eq!(result.changes.len(), 1, "{:?}", result.changes);
    let change = &result.changes[0];
    assert_eq!(change.kind, ChangeType::Move);
    let aspects = change
        .attributes
        .get("aspects")
        .and_then(|v| v.as_array())
        .unwrap();
    assert!(aspects.iter().any(|v| v == "body"));
}

#[test]
fn python_rename() {
    let old = parse(
        Language::Python,
        "service.py",
        "def fetch_user(user_id):\n    user = db.find(user_id)\n    return user\n",
    );
    let new = parse(
        Language::Python,
        "service.py",
        "def get_user(user_id):\n    user = db.find(user_id)\n    return user\n",
    );
    let result = diff_units(&old, &new, &Options::default());
    assert_eq!(result.changes.len(), 1);
    assert_eq!(result.changes[0].kind, ChangeType::Rename);
    assert_eq!(result.changes[0].name, "get_user");
}

#[test]
fn go_method_modify() {
    let old = parse(
        Language::Go,
        "auth.go",
        r#"
package auth

type Service struct{}

func (s *Service) Login(email string) bool {
	return s.backend.Login(email)
}
"#,
    );
    let new = parse(
        Language::Go,
        "auth.go",
        r#"
package auth

type Service struct{}

func (s *Service) Login(email string, remember bool) bool {
	return s.backend.Login(email, remember)
}
"#,
    );
    let result = diff_units(&old, &new, &Options::default());
    assert_eq!(result.changes.len(), 1);
    let change = &result.changes[0];
    assert_eq!(change.kind, ChangeType::Modify);
    assert_eq!(change.name, "Login");
}

#[test]
fn ts_local_rename_is_noise() {
    let old = parse(
        Language::TypeScript,
        "compute.ts",
        "export function compute(): number {\n  const tmp = 1;\n  const value = tmp + 2;\n  return value;\n}\n",
    );
    let new = parse(
        Language::TypeScript,
        "compute.ts",
        "export function compute(): number {\n  const result = 1;\n  const total = result + 2;\n  return total;\n}\n",
    );
    let result = diff_units(&old, &new, &Options::default());
    assert!(result.changes.is_empty(), "{:?}", result.changes);
}

#[test]
fn python_local_rename_is_noise() {
    let old = parse(
        Language::Python,
        "compute.py",
        "def compute():\n    tmp = 1\n    value = tmp + 2\n    return value\n",
    );
    let new = parse(
        Language::Python,
        "compute.py",
        "def compute():\n    result = 1\n    total = result + 2\n    return total\n",
    );
    let result = diff_units(&old, &new, &Options::default());
    assert!(result.changes.is_empty(), "{:?}", result.changes);
}

#[test]
fn go_local_rename_is_noise() {
    let old = parse(
        Language::Go,
        "compute.go",
        "package main\n\nfunc compute() int {\n\ttmp := 1\n\tvalue := tmp + 2\n\treturn value\n}\n",
    );
    let new = parse(
        Language::Go,
        "compute.go",
        "package main\n\nfunc compute() int {\n\tresult := 1\n\ttotal := result + 2\n\treturn total\n}\n",
    );
    let result = diff_units(&old, &new, &Options::default());
    assert!(result.changes.is_empty(), "{:?}", result.changes);
}

#[test]
fn ts_parameter_rename_is_noise() {
    let old = parse(
        Language::TypeScript,
        "compute.ts",
        "export function compute(tmp: number): number {\n  return tmp + 1;\n}\n",
    );
    let new = parse(
        Language::TypeScript,
        "compute.ts",
        "export function compute(value: number): number {\n  return value + 1;\n}\n",
    );
    let result = diff_units(&old, &new, &Options::default());
    assert!(result.changes.is_empty(), "{:?}", result.changes);
}

#[test]
fn python_parameter_rename_is_modify() {
    let old = parse(
        Language::Python,
        "compute.py",
        "def compute(tmp):\n    return tmp + 1\n",
    );
    let new = parse(
        Language::Python,
        "compute.py",
        "def compute(value):\n    return value + 1\n",
    );
    let result = diff_units(&old, &new, &Options::default());
    assert_eq!(result.changes.len(), 1);
    assert_eq!(result.changes[0].kind, ChangeType::Modify);
    assert!(result.changes[0]
        .attributes
        .get("aspects")
        .and_then(|v| v.as_array())
        .map(|aspects| aspects.iter().any(|v| v == "signature"))
        .unwrap_or(false));
}

#[test]
fn ts_default_value_change_is_not_normalized_away() {
    let old = parse(
        Language::TypeScript,
        "default.ts",
        "export function f(x: number = foo()): number {\n  return x;\n}\n",
    );
    let new = parse(
        Language::TypeScript,
        "default.ts",
        "export function f(x: number = bar()): number {\n  return x;\n}\n",
    );
    let result = diff_units(&old, &new, &Options::default());
    assert_eq!(result.changes.len(), 1);
    assert_eq!(result.changes[0].kind, ChangeType::Modify);
}

#[test]
fn go_type_rename_collapses_method_receiver_change() {
    let old = parse(
        Language::Go,
        "auth.go",
        "package auth\n\ntype OldService struct {\n\tbackend Backend\n}\n\nfunc (s *OldService) Login(email string) bool {\n\treturn s.backend.Login(email)\n}\n",
    );
    let new = parse(
        Language::Go,
        "auth.go",
        "package auth\n\ntype Service struct {\n\tbackend Backend\n}\n\nfunc (s *Service) Login(email string) bool {\n\treturn s.backend.Login(email)\n}\n",
    );
    let result = diff_units(&old, &new, &Options::default());
    assert_eq!(result.changes.len(), 1, "{:?}", result.changes);
    assert_eq!(result.changes[0].kind, ChangeType::Rename);
    assert_eq!(result.changes[0].name, "Service");
}

#[test]
fn go_type_rename_with_method_change_keeps_one_modify() {
    let old = parse(
        Language::Go,
        "auth.go",
        "package auth\n\ntype OldService struct {\n\tbackend Backend\n}\n\nfunc (s *OldService) Login(email string) bool {\n\treturn s.backend.Login(email)\n}\n",
    );
    let new = parse(
        Language::Go,
        "auth.go",
        "package auth\n\ntype Service struct {\n\tbackend Backend\n}\n\nfunc (s *Service) Login(email string, remember bool) bool {\n\treturn s.backend.Login(email, remember)\n}\n",
    );
    let result = diff_units(&old, &new, &Options::default());
    assert_eq!(result.changes.len(), 2, "{:?}", result.changes);
    let method = result
        .changes
        .iter()
        .find(|change| change.symbol_kind == cdiff_core::model::SymbolKind::Method)
        .unwrap();
    assert_eq!(method.kind, ChangeType::Modify);
    assert_eq!(
        method.attributes.get("moved_with_parent"),
        Some(&serde_json::Value::Bool(true))
    );
}

#[test]
fn unrelated_tiny_functions_are_not_fuzzy_matched() {
    let old = parse(
        Language::TypeScript,
        "utils.ts",
        "export function alpha(): null {\n  return null;\n}\n",
    );
    let new = parse(
        Language::TypeScript,
        "auth.ts",
        "export function beta(): null {\n  return null;\n}\n",
    );
    let result = diff_symbols(
        &old.symbols,
        &new.symbols,
        &Options::default(),
        &MatchContext::default(),
    );
    assert_eq!(result.changes.len(), 2, "{:?}", result.changes);
    assert!(result
        .changes
        .iter()
        .any(|change| change.kind == ChangeType::Add));
    assert!(result
        .changes
        .iter()
        .any(|change| change.kind == ChangeType::Remove));
}

#[test]
fn same_file_rename_with_rewrite_is_modify() {
    let old = parse(
        Language::TypeScript,
        "a.ts",
        "export function foo(x: string): string {\n  return x;\n}\n",
    );
    let new = parse(
        Language::TypeScript,
        "a.ts",
        "export function bar(x: string): string {\n  return x.trim();\n}\n",
    );
    let result = diff_units(&old, &new, &Options::default());
    assert_eq!(result.changes.len(), 1, "{:?}", result.changes);
    let change = &result.changes[0];
    assert_eq!(change.kind, ChangeType::Modify);
    assert_eq!(change.name, "bar");
    assert_eq!(
        change.attributes.get("renamed_from"),
        Some(&serde_json::Value::String("foo".to_string()))
    );
}

#[test]
fn consolidating_two_deleted_scripts_reports_one_move_per_symbol() {
    let features = parse(
        Language::TypeScript,
        "scripts/_debug-features.ts",
        r#"
function loadEnv(path: string): Record<string, string> {
  const raw = readFileSync(path, "utf8");
  const env: Record<string, string> = {};
  return env;
}

async function main() {
  const env = loadEnv("./.env");
  await initGEE(env);
  console.log("done");
}
"#,
    );
    let sample = parse(
        Language::TypeScript,
        "scripts/_debug-sample.ts",
        r#"
function loadEnv(path: string): Record<string, string> {
  const raw = readFileSync(path, "utf8");
  const env: Record<string, string> = {};
  flush(env);
  return env;
}

function chunkByCell<T extends { lat: number }>(items: T[]): T[][] {
  const map = new Map<string, T[]>();
  return [...map.values()];
}

async function main() {
  const env = loadEnv("./.env");
  await initGEE(env);
  console.log("done");
}
"#,
    );
    let consolidated = parse(
        Language::TypeScript,
        "scripts/inspect-cannabis.ts",
        r#"
function loadEnv(path: string): Record<string, string> {
  const raw = readFileSync(path, "utf8");
  const env: Record<string, string> = {};
  flush(env);
  return env;
}

async function main(): Promise<void> {
  const env = loadEnv("./.env");
  await initGEE(env);
  console.log("done");
}
"#,
    );

    let mut old_symbols = features.symbols.clone();
    old_symbols.extend(sample.symbols.clone());
    let result = diff_symbols(
        &old_symbols,
        &consolidated.symbols,
        &Options::default(),
        &MatchContext::default(),
    );

    let moved: Vec<_> = result
        .changes
        .iter()
        .filter(|change| change.kind == ChangeType::Move)
        .collect();
    assert_eq!(moved.len(), 2, "{:?}", result.changes);
    assert!(moved
        .iter()
        .all(|change| change.old.as_ref().unwrap().file == "scripts/_debug-sample.ts"));
    let removed: Vec<_> = result
        .changes
        .iter()
        .filter(|change| change.kind == ChangeType::Remove)
        .map(|change| change.name.as_str())
        .collect();
    assert_eq!(removed, vec!["chunkByCell"]);
    assert!(!result.changes.iter().any(|change| {
        matches!(change.kind, ChangeType::Remove | ChangeType::Add)
            && matches!(change.name.as_str(), "loadEnv" | "main")
    }));
    let counts = cdiff_core::schema::ChangeCounts::from_changes(&result.changes);
    assert_eq!(
        counts.add + counts.remove + counts.rename + counts.moved + counts.modify,
        result.changes.len()
    );
}

#[test]
fn same_named_unrelated_functions_are_not_a_move() {
    let old = parse(
        Language::TypeScript,
        "db.ts",
        r#"
export function init(): void {
  connectDatabasePool();
  warmPreparedStatements();
}
"#,
    );
    let new = parse(
        Language::TypeScript,
        "ui.ts",
        r#"
export function init(): void {
  renderTemplates();
  flushStyleCache();
}
"#,
    );
    let result = diff_symbols(
        &old.symbols,
        &new.symbols,
        &Options::default(),
        &MatchContext::default(),
    );
    assert_eq!(result.changes.len(), 2, "{:?}", result.changes);
    assert!(!result
        .changes
        .iter()
        .any(|change| change.kind == ChangeType::Move));
    assert!(result
        .changes
        .iter()
        .any(|change| change.kind == ChangeType::Remove));
    assert!(result
        .changes
        .iter()
        .any(|change| change.kind == ChangeType::Add));
}

#[test]
fn a_copy_of_a_surviving_symbol_is_an_add() {
    let old = parse(
        Language::TypeScript,
        "src/a.ts",
        r#"
export function foo(): number {
  return computeValue();
}
"#,
    );
    let new_a = parse(
        Language::TypeScript,
        "src/a.ts",
        r#"
export function foo(): number {
  return computeValue();
}
"#,
    );
    let copy = parse(
        Language::TypeScript,
        "src/copy.ts",
        r#"
export function foo(): number {
  return computeValue();
}
"#,
    );
    let mut new_symbols = new_a.symbols.clone();
    new_symbols.extend(copy.symbols.clone());
    let result = diff_symbols(
        &old.symbols,
        &new_symbols,
        &Options::default(),
        &MatchContext::default(),
    );
    assert_eq!(result.changes.len(), 1, "{:?}", result.changes);
    assert_eq!(result.changes[0].kind, ChangeType::Add);
    assert_eq!(result.changes[0].new.as_ref().unwrap().file, "src/copy.ts");
}
