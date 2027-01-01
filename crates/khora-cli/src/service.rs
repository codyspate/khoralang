//! What `khora new --service` writes.
//!
//! The files are in `templates/service`, as the command writes them but for
//! the package's name, so they can be read and edited as what they are.
//! `tests/new_service.rs` checks, formats, tests and runs what comes out.

/// The name the templates are written under, which no file keeps.
const NAME: &str = "my_service";

/// The name the templates give the image, which no file keeps.
const IMAGE: &str = "my-service";

/// Where the README starts to describe files a nested service does not get.
const SHIPPING: &str = "\n## Ship it\n";

/// `[permissions]` for a service: what it uses, and every other kind written
/// down as empty.
///
/// The empty lists say what `default = "deny"` already does. They are here
/// because this table is where most readers meet permissions, and a kind
/// nobody sees is one nobody knows can be held shut.
pub const PERMISSIONS: &str = r#"
# What the program may reach. Anything else is refused.
[permissions]
default = "deny"
listen = ["1024-65535"] # any port `PORT` may name
env = ["PORT", "LOG_LEVEL", "REQUEST_LIMIT_MS"]
network = [] # hosts to connect to, as "api.example.com:443"
process = [] # programs to run, as "git"

[permissions.fs]
read = [] # paths, as "./data/**"
write = []
"#;

/// `[lints]` for a service.
///
/// **Not every lint at `deny`**: an unused import in the middle of an edit is
/// not worth a failed run. These are the ones that mean the program or its
/// signatures say something untrue.
pub const LINTS: &str = r#"
[lints]
discarded-result = "deny"
nested-verdict = "deny"
undocumented-export = "deny"
unreachable-code = "deny"
unused-capability = "deny"
unused-mark = "deny"
# The HTTP router and `timeout` may still change between minor versions.
preview-api = "allow"

# One way to write each thing. `khora check --fix` rewrites most of the others.
[lints.idiomatic]
level = "deny"
"#;

/// What `docker build --tag` accepts for a package called `name`.
///
/// **Docker refuses an uppercase letter, an underscore at either end, and
/// three in a row**, and a package name may have all of them, so `MyApi` had a
/// README and a workflow whose `docker build` stopped at the tag.
fn image_name(name: &str) -> String {
    let parts: Vec<String> = name.split('_').filter(|part| !part.is_empty()).map(str::to_lowercase).collect();
    parts.join("_")
}

/// The files of a service called `name`, each with its path.
///
/// **One below another project gets no workflow and no Dockerfile**, which
/// `nested` says: a workspace member, or a package whose compiler a
/// `khora.toml` above it pins. GitHub reads workflows at the root of a
/// repository only, so one further down would never run and look as if it did;
/// and the image is built from its own directory, where the `[toolchain]` pin
/// and the shared version are not. The README loses the section about them.
pub fn files(name: &str, nested: bool) -> Vec<(&'static str, String)> {
    let image = image_name(name);
    let named = |text: &str| text.replace(NAME, name).replace(IMAGE, &image);
    let readme = include_str!("../templates/service/README.md");
    let readme = match readme.split_once(SHIPPING) {
        Some((before, _)) if nested => before,
        _ => readme,
    };
    let mut files = vec![
        ("src/main.kh", named(include_str!("../templates/service/src/main.kh"))),
        ("src/routes.kh", named(include_str!("../templates/service/src/routes.kh"))),
        ("src/users.kh", named(include_str!("../templates/service/src/users.kh"))),
        ("README.md", named(readme)),
        ("AGENTS.md", named(include_str!("../templates/service/AGENTS.md"))),
    ];
    if !nested {
        files.extend([
            ("Dockerfile", named(include_str!("../templates/service/Dockerfile"))),
            (".dockerignore", named(include_str!("../templates/service/dockerignore"))),
            (".github/workflows/ci.yml", named(include_str!("../templates/service/ci.yml"))),
        ]);
    }
    files
}
