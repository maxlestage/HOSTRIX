//! The database migrations of a project: which files they are, and which
//! ones an earlier release could not live with.
//!
//! A migration is *destructive* when it removes, renames or changes the type
//! of something the release before used: its data is lost, or its code no
//! longer finds what it expects. Going back to that release is then not
//! going back to what worked.
//!
//! [`files`] finds them where the usual tools keep them; [`judge`] reads one:
//! SQL (Prisma, sqlx, Diesel, goose, dbmate, Flyway…), or the code of an ORM
//! (Rails, Django, Alembic, Laravel, Knex, Sequelize, TypeORM, Entity
//! Framework, Ecto), SQL written in its texts included. What undoes a migration
//! (`down`, `downgrade`) is not looked at: it does not run on the way up.
//!
//! It reads, it does not run: a migration made by the code of the
//! application, or in another language, is not seen, and `[migrations]
//! destructive = true` says it. The comment `hostrix: reversible` in a file
//! says the opposite of one judged wrongly.

use std::path::Path;

/// The folders migrations are kept in.
const FOLDERS: &[&str] = &["migrations", "migration", "migrate"];

/// The files read.
const EXTENSIONS: &[&str] = &[
    "sql", "rb", "py", "php", "js", "mjs", "cjs", "ts", "cs", "exs",
];

/// How many are looked at, and how deep.
const MAX_FILES: usize = 5_000;
const MAX_DEPTH: usize = 10;

/// The comment that says a migration can be undone.
const REVERSIBLE: &str = "hostrix: reversible";

/// The migrations of the project at `dir`, relative to it, sorted: those
/// where tools keep them, and every one under `more`.
pub fn files(dir: &Path, more: &[String]) -> Vec<String> {
    let more: Vec<&str> = more
        .iter()
        .map(|p| p.trim_start_matches("./").trim_end_matches('/'))
        .collect();
    let mut found = Vec::new();
    let mut stack = vec![(dir.to_path_buf(), String::new(), 0usize)];
    while let Some((path, rel, depth)) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&path) else {
            continue;
        };
        for entry in entries.filter_map(Result::ok) {
            if found.len() >= MAX_FILES {
                break;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            let child = if rel.is_empty() {
                name.clone()
            } else {
                format!("{rel}/{name}")
            };
            // Links are not followed.
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let asked = more
                .iter()
                .any(|m| child == *m || child.starts_with(&format!("{m}/")));
            if kind.is_dir() {
                let leads = more.iter().any(|m| m.starts_with(&format!("{child}/")));
                let skipped =
                    name.starts_with('.') || crate::analysis::SKIPPED.contains(&name.as_str());
                if depth < MAX_DEPTH && (asked || leads || !skipped) {
                    stack.push((entry.path(), child, depth + 1));
                }
            } else if kind.is_file() && migration(&child, asked) {
                found.push(child);
            }
        }
    }
    found.sort();
    found
}

/// Whether `path` is a migration on the way up.
fn migration(path: &str, asked: bool) -> bool {
    let mut parts: Vec<&str> = path.split('/').collect();
    let Some(name) = parts.pop() else {
        return false;
    };
    let kept = asked
        || parts.iter().any(|p| FOLDERS.contains(p))
        || parts.windows(2).any(|w| w == ["alembic", "versions"]);
    let lower = name.to_ascii_lowercase();
    let read = lower
        .rsplit_once('.')
        .is_some_and(|(_, ext)| EXTENSIONS.contains(&ext));
    // Flyway: `U2__undo.sql`.
    let undo = lower.ends_with(".sql")
        && lower
            .strip_prefix('u')
            .is_some_and(|r| r.starts_with(|c: char| c.is_ascii_digit()) && r.contains("__"));
    let other = undo
        || lower == "down.sql"
        || lower.contains(".down.")
        || lower.contains(".undo.")
        || lower.ends_with(".d.ts")
        || lower.ends_with(".designer.cs")
        || lower.ends_with("modelsnapshot.cs")
        || ["__init__.py", "env.py", "schema.rb"].contains(&lower.as_str());
    kept && read && !other
}

/// Why the migration `name` of the project at `dir` is destructive; `None`
/// when it is not. One that cannot be read is: nothing says it is not.
pub fn judge(dir: &Path, name: &str) -> Option<String> {
    match crate::read_text(dir, name) {
        Ok(Some(text)) => read(name, &text),
        _ => Some("cannot be read".into()),
    }
}

/// The same for its `text`.
pub fn read(name: &str, text: &str) -> Option<String> {
    if text.to_ascii_lowercase().contains(REVERSIBLE) {
        return None;
    }
    let up = way_up(text);
    if name.to_ascii_lowercase().ends_with(".sql") {
        return sql(&up);
    }
    let hash = [".py", ".rb", ".php", ".exs"]
        .iter()
        .any(|end| name.ends_with(end));
    let (code, texts) = split(&up, hash);
    let said = if name.ends_with(".exs") {
        ecto(&code)
    } else {
        calls(&code)
    };
    said.or_else(|| texts.iter().find_map(|t| sql(t)))
}

/// `text` without what undoes it.
fn way_up(text: &str) -> String {
    let mut up = true;
    let mut out = String::with_capacity(text.len());
    for line in text.lines() {
        let words: String = line
            .to_ascii_lowercase()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        if let Some(way) = direction(&words) {
            up = way;
        }
        if up {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

/// Whether the line `words` starts the way up (`true`) or down.
fn direction(words: &str) -> Option<bool> {
    // goose, sql-migrate and dbmate say it in a comment.
    if let Some(comment) = words.strip_prefix("--") {
        return match comment.trim_start() {
            c if c.starts_with("+goose down")
                || c.starts_with("+migrate down")
                || c.starts_with("migrate:down") =>
            {
                Some(false)
            }
            c if c.starts_with("+goose up")
                || c.starts_with("+migrate up")
                || c.starts_with("migrate:up") =>
            {
                Some(true)
            }
            _ => None,
        };
    }
    let starts = |ways: &[&str]| {
        ways.iter().any(|way| {
            [
                format!("def {way}"),
                format!("public function {way}"),
                format!("function {way}"),
                format!("async function {way}"),
                format!("export function {way}"),
                format!("export async function {way}"),
                format!("export const {way}"),
                format!("exports.{way}"),
                format!("module.exports.{way}"),
                format!("public async {way}"),
                format!("protected override void {way}"),
                format!("async {way}"),
                format!("{way}:"),
                format!("{way}("),
            ]
            .iter()
            .any(|start| {
                words.strip_prefix(start.as_str()).is_some_and(|rest| {
                    start.ends_with([':', '('])
                        || !rest.starts_with(|c: char| c.is_alphanumeric() || c == '_')
                })
            })
        })
    };
    if starts(&["down", "downgrade"]) {
        Some(false)
    } else if starts(&["up", "upgrade", "change"]) {
        Some(true)
    } else {
        None
    }
}

/// The code of `text` without its comments, and its texts apart. `hash`:
/// `#` starts a comment.
fn split(text: &str, hash: bool) -> (String, Vec<String>) {
    let chars: Vec<char> = text.chars().collect();
    let (mut code, mut texts) = (String::with_capacity(text.len()), Vec::new());
    let mut i = 0;
    let at = |i: usize| chars.get(i).copied().unwrap_or('\0');
    while i < chars.len() {
        let c = chars[i];
        if (hash && c == '#') || (c == '/' && at(i + 1) == '/') {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
        } else if c == '/' && at(i + 1) == '*' {
            i += 2;
            while i < chars.len() && !(chars[i] == '*' && at(i + 1) == '/') {
                i += 1;
            }
            i += 2;
        } else if matches!(c, '"' | '\'' | '`') {
            let quotes = if at(i + 1) == c && at(i + 2) == c {
                3
            } else {
                1
            };
            i += quotes;
            let mut inside = String::new();
            while i < chars.len() && !(0..quotes).all(|q| at(i + q) == c) {
                if chars[i] == '\\' {
                    i += 1;
                }
                inside.push(at(i));
                i += 1;
            }
            i += quotes;
            texts.push(inside);
            code.push(' ');
        } else {
            code.push(c);
            i += 1;
        }
    }
    (code, texts)
}

/// What a migration of Ecto, one call a line, removes, renames or changes.
fn ecto(code: &str) -> Option<String> {
    code.lines().map(str::trim).find_map(|line| {
        let end = line.find(|c: char| !(c.is_alphanumeric() || c == '_'))?;
        let rest = line[end..].trim_start_matches(['(', ' ']);
        let why = match &line[..end] {
            // An index too, that holds nothing of its own.
            "drop" | "drop_if_exists" if rest.starts_with("table") => "drops a table",
            "remove" | "remove_if_exists" => "drops a column",
            "rename" if rest.contains("to: table") => "renames a table",
            "rename" => "renames a column",
            // `modify :name, :text, null: false, from: :text`.
            "modify" => {
                let word = |text: &str| {
                    let text = text.trim_start_matches([' ', '{', '(']);
                    let end = text.find([',', ' ', ')', '}']).unwrap_or(text.len());
                    text[..end].to_owned()
                };
                let new = rest.split_once(',').map(|(_, rest)| word(rest));
                let old = rest.split_once("from:").map(|(_, rest)| word(rest));
                if new.is_some() && new == old {
                    return None;
                }
                "changes the type of a column"
            }
            _ => return None,
        };
        Some(why.to_owned())
    })
}

/// What a call of an ORM removes, renames or changes.
fn calls(code: &str) -> Option<String> {
    let mut rest = code;
    while let Some(start) = rest.find(|c: char| c.is_alphanumeric() || c == '_') {
        let word = &rest[start..];
        let end = word
            .find(|c: char| !(c.is_alphanumeric() || c == '_'))
            .unwrap_or(word.len());
        let after = &word[end..];
        // drop_column, dropColumn and DropColumn are the same.
        let name = word[..end].replace('_', "").to_ascii_lowercase();
        let why = match name.as_str() {
            "droptable" | "droptables" | "droptableifexists" | "dropjointable" | "dropifexists"
            | "deletemodel" | "dropcollection" => Some("drops a table"),
            "drop" if rest[..start].ends_with("::") => Some("drops a table"),
            "dropschema" => Some("drops a schema"),
            "dropcolumn" | "dropcolumns" | "removecolumn" | "removecolumns" | "removefield"
            | "removereference" | "removebelongsto" | "removetimestamps" => Some("drops a column"),
            "renametable" | "renamemodel" => Some("renames a table"),
            "renamecolumn" | "renamefield" => Some("renames a column"),
            // Prisma 8.
            "altercolumntype" => Some("changes the type of a column"),
            "changecolumn" => Some("changes the type of a column"),
            // Alembic and Entity Framework use it for a default value too.
            "altercolumn" => {
                let arguments = arguments(after);
                if arguments.contains("new_column_name") {
                    Some("renames a column")
                } else if arguments.contains("type_") || arguments.contains("oldType") {
                    Some("changes the type of a column")
                } else {
                    None
                }
            }
            _ => None,
        };
        if let Some(why) = why {
            return Some(why.to_owned());
        }
        rest = after;
        // What precedes the next word is still needed (`Schema::drop`).
        if rest.is_empty() {
            break;
        }
    }
    None
}

/// The arguments of the call `after` its name.
fn arguments(after: &str) -> &str {
    let Some(open) = after.find('(') else {
        return "";
    };
    let mut depth = 0usize;
    for (i, c) in after[open..].char_indices() {
        match c {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return &after[open..open + i];
                }
            }
            _ => {}
        }
    }
    &after[open..]
}

/// What `text`, SQL, removes, renames or changes.
fn sql(text: &str) -> Option<String> {
    let bare = bare_sql(text);
    bare.split(';').find_map(|statement| {
        let words: Vec<String> = statement
            .split(|c: char| !(c.is_alphanumeric() || c == '_'))
            .filter(|w| !w.is_empty())
            .map(str::to_ascii_uppercase)
            .collect();
        let words: Vec<&str> = words.iter().map(String::as_str).collect();
        statement_does(&words).map(str::to_owned)
    })
}

/// `text` without its comments and its texts.
fn bare_sql(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let at = |i: usize| chars.get(i).copied().unwrap_or('\0');
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < chars.len() {
        match chars[i] {
            '-' if at(i + 1) == '-' => {
                while i < chars.len() && chars[i] != '\n' {
                    i += 1;
                }
            }
            '/' if at(i + 1) == '*' => {
                i += 2;
                while i < chars.len() && !(chars[i] == '*' && at(i + 1) == '/') {
                    i += 1;
                }
                i += 2;
            }
            '\'' => {
                i += 1;
                while i < chars.len() && chars[i] != '\'' {
                    i += 1;
                }
                i += 1;
                out.push(' ');
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    out
}

fn statement_does(words: &[&str]) -> Option<&'static str> {
    // Anywhere: also in a block (`DO $$ BEGIN … END $$`).
    for (i, word) in words.iter().enumerate() {
        let next = words.get(i + 1).copied().unwrap_or("");
        match (*word, next) {
            ("DROP", "TABLE") => return Some("drops a table"),
            ("DROP", "SCHEMA" | "DATABASE") => return Some("drops a schema"),
            ("DROP", "COLUMN") => return Some("drops a column"),
            ("DROP", "TYPE") => return Some("drops a type"),
            ("DELETE", "FROM") => return Some("deletes rows"),
            ("TRUNCATE", _) if i == 0 || next == "TABLE" => return Some("empties a table"),
            ("RENAME", "TABLE") => return Some("renames a table"),
            _ => {}
        }
    }
    let alter = words
        .windows(2)
        .position(|w| w == ["ALTER", "TABLE"])
        .map(|at| &words[at + 2..])?;
    for (i, word) in alter.iter().enumerate() {
        let next = alter.get(i + 1).copied().unwrap_or("");
        match *word {
            // `ALTER TABLE t DROP c`: the word COLUMN may be left out.
            "DROP"
                if !matches!(
                    next,
                    "INDEX"
                        | "KEY"
                        | "CONSTRAINT"
                        | "PRIMARY"
                        | "FOREIGN"
                        | "CHECK"
                        | "DEFAULT"
                        | "NOT"
                        | "IDENTITY"
                        | "EXPRESSION"
                        | ""
                ) =>
            {
                return Some("drops a column");
            }
            "RENAME" if matches!(next, "TO" | "AS") => return Some("renames a table"),
            "RENAME" if !matches!(next, "INDEX" | "KEY" | "CONSTRAINT" | "") => {
                return Some("renames a column");
            }
            "MODIFY" | "CHANGE" => return Some("changes the type of a column"),
            // `ALTER [COLUMN] c [SET DATA] TYPE t`.
            "ALTER"
                if alter[i + 1..]
                    .iter()
                    .take(5)
                    .take_while(|w| !matches!(**w, "ADD" | "DROP" | "ALTER"))
                    .any(|w| *w == "TYPE") =>
            {
                return Some("changes the type of a column");
            }
            _ => {}
        }
    }
    None
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn sql_that_the_release_before_cannot_live_with() {
        for (text, why) in [
            ("DROP TABLE orders;", "drops a table"),
            ("drop table if exists \"orders\"", "drops a table"),
            ("ALTER TABLE users DROP COLUMN age;", "drops a column"),
            ("ALTER TABLE `users` DROP `age`;", "drops a column"),
            ("ALTER TABLE a ADD b int, DROP COLUMN c;", "drops a column"),
            ("ALTER TABLE users RENAME TO people;", "renames a table"),
            ("RENAME TABLE a TO b;", "renames a table"),
            (
                "ALTER TABLE users RENAME COLUMN a TO b;",
                "renames a column",
            ),
            ("ALTER TABLE users RENAME a TO b;", "renames a column"),
            (
                "ALTER TABLE u ALTER COLUMN a SET DATA TYPE int USING a::int;",
                "changes the type of a column",
            ),
            (
                "alter table u alter a type bigint;",
                "changes the type of a column",
            ),
            (
                "ALTER TABLE u MODIFY a VARCHAR(10);",
                "changes the type of a column",
            ),
            ("TRUNCATE sessions;", "empties a table"),
            ("DELETE FROM users WHERE old;", "deletes rows"),
            (
                "CREATE TABLE a (b int);\nDO $$ BEGIN DROP TABLE c; END $$;",
                "drops a table",
            ),
        ] {
            assert_eq!(read("1.sql", text).as_deref(), Some(why), "{text}");
        }
    }

    #[test]
    fn sql_that_only_adds_is_fine() {
        for text in [
            "",
            "CREATE TABLE users (id int REFERENCES a ON DELETE CASCADE, type text);",
            "ALTER TABLE users ADD COLUMN type text DEFAULT 'drop table x';",
            "ALTER TABLE users ALTER COLUMN a SET DEFAULT 1, ADD COLUMN type text;",
            "ALTER TABLE users ALTER COLUMN a DROP NOT NULL, ALTER COLUMN b DROP DEFAULT;",
            "ALTER TABLE users DROP CONSTRAINT c; DROP INDEX i;",
            "ALTER TABLE users RENAME CONSTRAINT a TO b; ALTER INDEX a RENAME TO b;",
            "ALTER TYPE mood ADD VALUE 'fine';",
            "-- DROP TABLE users;\n/* TRUNCATE users; */ CREATE INDEX i ON users (a);",
            "INSERT INTO notes VALUES ('it''s; DROP TABLE users;');",
            "CREATE TRIGGER t BEFORE TRUNCATE ON users EXECUTE FUNCTION f();",
        ] {
            assert_eq!(read("1.sql", text), None, "{text}");
        }
    }

    #[test]
    fn what_undoes_a_migration_does_not_count() {
        for text in [
            "-- +goose Up\nCREATE TABLE a (b int);\n-- +goose Down\nDROP TABLE a;",
            "-- migrate:up\nCREATE TABLE a (b int);\n\n-- migrate:down\nDROP TABLE a;",
        ] {
            assert_eq!(read("1.sql", text), None, "{text}");
        }
        // And what comes back up after it does.
        let both = "-- +goose Down\nDROP TABLE a;\n-- +goose Up\nDROP TABLE b;";
        assert!(read("1.sql", both).is_some());
        for (name, text) in [
            (
                "1.py",
                "def upgrade():\n    op.create_table('a')\n\ndef downgrade():\n    op.drop_table('a')\n",
            ),
            (
                "1.rb",
                "class A < ActiveRecord::Migration[8.0]\n  def up\n    create_table :a\n  end\n  def down\n    drop_table :a\n  end\nend\n",
            ),
            (
                "1.php",
                "<?php\npublic function up(): void { Schema::create('a'); }\npublic function down(): void { Schema::dropIfExists('a'); }\n",
            ),
            (
                "1.js",
                "exports.up = (knex) => knex.schema.createTable('a');\nexports.down = (knex) => knex.schema.dropTable('a');\n",
            ),
            (
                "1.ts",
                "export class A {\n  public async up(q) { await q.query(`CREATE TABLE a (b int)`); }\n  public async down(q) { await q.query(`DROP TABLE a`); }\n}\n",
            ),
            (
                "1.cs",
                "protected override void Up(MigrationBuilder m) { m.CreateTable(\"a\"); }\nprotected override void Down(MigrationBuilder m) { m.DropTable(\"a\"); }\n",
            ),
        ] {
            assert_eq!(read(name, text), None, "{name}");
        }
    }

    #[test]
    fn the_code_of_an_orm_is_read_too() {
        for (name, text, why) in [
            (
                "1.rb",
                "def change\n  remove_column :users, :age\nend",
                "drops a column",
            ),
            (
                "1.py",
                "operations = [migrations.RemoveField('user', 'age')]",
                "drops a column",
            ),
            (
                "2.py",
                "def upgrade():\n  op.alter_column('u', 'a', existing_type=sa.String(5), type_=sa.Text())",
                "changes the type of a column",
            ),
            (
                "3.py",
                "operations = [migrations.RunSQL(\"\"\"DROP TABLE a\"\"\")]",
                "drops a table",
            ),
            (
                "1.php",
                "public function up() { Schema::drop('a'); }",
                "drops a table",
            ),
            (
                "1.ts",
                "public async up(q) { await q.query(`ALTER TABLE \"u\" DROP COLUMN \"a\"`); }",
                "drops a column",
            ),
            (
                "1.js",
                "up: (q) => q.renameColumn('u', 'a', 'b'),\ndown: (q) => q.renameColumn('u', 'b', 'a')",
                "renames a column",
            ),
            (
                "1.exs",
                "def change do\n  drop_if_exists table(:posts)\nend",
                "drops a table",
            ),
            (
                "2.exs",
                "def up do\n  alter table(:users) do\n    remove :age, :integer\n  end\nend",
                "drops a column",
            ),
            (
                "3.exs",
                "rename table(:users), :name, to: :full_name",
                "renames a column",
            ),
            (
                "4.exs",
                "rename table(:a), to: table(:b)",
                "renames a table",
            ),
            (
                "5.exs",
                "modify :age, :bigint, from: :integer",
                "changes the type of a column",
            ),
            (
                "6.exs",
                "execute \"ALTER TABLE users DROP COLUMN age\"",
                "drops a column",
            ),
        ] {
            assert_eq!(read(name, text).as_deref(), Some(why), "{name}: {text}");
        }
        for (name, text) in [
            (
                "1.py",
                "def upgrade():\n  op.alter_column('u', 'a', server_default='x')  # drop_table",
            ),
            (
                "1.rb",
                "def change\n  change_column_null :u, :a, false\nend",
            ),
            (
                "1.js",
                "// dropTable\nexports.up = (k) => k('u').insert({});",
            ),
            (
                "1.exs",
                "def change do\n  # remove :age\n  create table(:users) do\n    add :age, :integer\n  end\n\
                 \x20 drop index(:users, [:name])\n  alter table(:users) do\n\
                 \x20   modify :name, :text, null: false, from: :text\n  end\nend",
            ),
            (
                "2.exs",
                "def up do\n  create table(:a)\nend\n\ndef down do\n  drop table(:a)\nend",
            ),
        ] {
            assert_eq!(read(name, text), None, "{name}: {text}");
        }
    }

    #[test]
    fn a_comment_says_it_can_be_undone() {
        let text =
            "-- hostrix: reversible (the column was never used)\nALTER TABLE a DROP COLUMN b;";
        assert_eq!(read("1.sql", text), None);
    }

    #[test]
    fn migrations_are_found_where_tools_keep_them() {
        let dir = tempfile::tempdir().unwrap();
        for name in [
            "prisma/migrations/2024_init/migration.sql",
            "db/migrate/20240101_users.rb",
            "shop/migrations/0001_initial.py",
            "shop/migrations/__init__.py",
            "alembic/versions/ab12_users.py",
            "alembic/env.py",
            "migrations/0002_a.up.sql",
            "migrations/0002_a.down.sql",
            "migrations/U2__undo.sql",
            "migrations/users__table.sql",
            "migrations/README.md",
            "node_modules/x/migrations/1.sql",
            "tests/migrations/1.sql",
            "src/main.py",
            "sql/changes/1.sql",
        ] {
            let path = dir.path().join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "").unwrap();
        }
        assert_eq!(
            files(dir.path(), &[]),
            [
                "alembic/versions/ab12_users.py",
                "db/migrate/20240101_users.rb",
                "migrations/0002_a.up.sql",
                "migrations/users__table.sql",
                "prisma/migrations/2024_init/migration.sql",
                "shop/migrations/0001_initial.py",
            ]
        );
        let more = files(dir.path(), &["./sql/changes/".to_owned()]);
        assert!(more.contains(&"sql/changes/1.sql".to_owned()), "{more:?}");
        assert_eq!(judge(dir.path(), "migrations/users__table.sql"), None);
        assert!(judge(dir.path(), "migrations/gone.sql").is_some());
    }
}
