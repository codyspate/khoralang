---
title: Editor setup
sidebar:
  order: 4
---

Khora ships one language server as part of the compiler toolchain: `khora lsp`. It is backed by the same compiler queries used by `khora check`, so the diagnostics and type information you see in your editor come from the compiler itself.

Your editor should launch the server for `.kh` files; you normally do not need to run it in a terminal yourself.

## VS Code

The extension is not on the Marketplace yet. Install it from a release:

1. Download `khora-vscode-<version>.vsix` from the newest `vscode-v*` release on GitHub — the `vscode-v0.3.3` release publishes `khora-vscode-0.3.3.vsix`. The extension is versioned separately from the compiler, so that number is not a Khora toolchain version.
2. Run `code --install-extension khora-vscode-<version>.vsix`, or use **Extensions: Install from VSIX** in the command palette.

It needs `khora` on your `PATH`, which both installers arrange. If it cannot find one it says so and offers to open the `khora.server.path` setting rather than failing quietly. Format-on-save is turned on for `.kh` files only.

The status bar shows which toolchain answered, and turns yellow when a project pins a version that is not installed.

## Language server command

Configure an LSP client with:

```text
command: khora
args:    lsp
```

The server currently provides:

- compiler diagnostics and hover information;
- formatting;
- completion and signature help;
- go-to-definition and find-references;
- document and workspace symbols;
- semantic tokens;
- code actions and code lenses;
- highlighting every mention of the name under the cursor;
- go to the *type* of an expression, and to every `impl` of a type or trait;
- folding, and expand-selection through the tree;
- inlay hints: the capability and failure rows a call needs, and the inferred type of a binding that does not say its own;
- rename, for every kind of name and across every file of the opened project that uses it, or a message saying why not;

Quick fixes are offered only where a diagnostic's own message names one edit and there is nothing to choose, because an action is applied by somebody who read four words of it. Eight qualify today: adding the `!` a call needs; writing the `with` row of a function that uses an effect its signature does not ask for; writing out the trait members an impl has not, with their signatures copied from the trait and `Self` swapped for the type being implemented; writing every missing `match` or `catch` arm at once, qualified the way the arms already there are, with `todo()` for a body; removing an unused import together with one separating comma; renaming an unused binding to `_name`; taking the spelling a "did you mean" suggests; and adding a record's missing field, again with `todo()`. The message that says a call needs a capability the function does not require offers the signature edit and nothing beside it, because propagating the requirement outwards is one of two answers and only that one is spelled out.

Inside a `with { .. }`, completion offers whole handlers: typing an effect's name inserts `clock: handler for Clock { unix_seconds: fn () => todo(), unix_millis: fn () => todo(), monotonic_millis: fn () => todo(), sleep: fn a => todo() }`, with a closure of the right arity for every operation the effect declares. Where the code inside the block still needs a capability, the entry is labeled the way the requirement asked for it and sorted first. A signature's `with` clause is a different row and offers types instead.

Completion offers every public name in the workspace, not only what the file has imported, and accepting one that is not in scope writes the `import` with it: merged into an existing import of that module, or placed in sorted order among the others. Names from elsewhere sort below everything already in scope. The documentation for one is fetched when you highlight it rather than for the whole list, which is what keeps the list fast against a workspace the size of `std`.

Assists are the other half, and answer a different question: not what is wrong, but what you want done where the cursor is. A `let` with no annotation offers to write its inferred type down as text, which an inlay hint can only draw. A selected expression offers to become a `let` above the statement it was in. That one refuses where lifting it would cross something conditional, an `if` branch, a `match` arm, a lambda body, or the far side of `&&`, because running code the program said to skip is not a refactoring.

A selection also offers to become a **function**, and that one is offered in all the places the `let` refuses: hoisting an expression runs it earlier, and a call left where the expression was runs at exactly the same moment. Blocks count here too, so selecting a run of statements and naming them is one keystroke.

What it writes is the interesting part. Parameters are the bindings the selection uses and does not declare, typed from the checker; the return type is the selection's own; and the `with` and `raises` clauses are written from what the calls inside actually demanded. So extracting three lines that reach a database and can fail produces

```khora
fn extracted(id: Int) -> Row with { db: Db } raises DbError {
  one_row(db.query("select .. where id = $1", [Cell::Number(id)])!)!
}
```

with the call site given its `!`. Nothing about the selection said `Db` — the checker recorded what each call needed while it was type-checking, and the assist reads it back rather than working it out again. It refuses a selection containing a `with` block or a `catch`, because those *answer* a row and the signature would then over-state what escapes; and a block that assigns to a binding it did not declare, because a parameter is a value and the write would land on a copy.

"Apply idiomatic fixes" (`source.fixAll.khora`) rewrites everything the `idiomatic` lint group reports in the file, exactly as `khora check --fix` does, and only when the project has switched the group on. It is a source action, so an editor runs it on save when asked to, and it is not offered in the lightbulb menu. In VS Code:

```json
"editor.codeActionsOnSave": { "source.fixAll": "explicit" }
```

The rewrites are listed in [Lints](/docs/reference/lints/#fixing-what-they-find).

A code lens marks what a function absorbs rather than passes on: `installs { db } · catches DbError` above a function whose signature mentions neither. Rows are transitive, so a lens repeating a signature would be noise; a `with` block and a `catch` are the two places that stops being true, and they are what the type system deliberately hides.

Rename works from any place the name is written, and on any kind of name: functions, constants, types, constructors, fields, methods, trait members, effects and their operations, capability labels, rows, contexts, type parameters, parameters and locals. It edits the declaration, every use, and the import that brings the name into each file. That includes names inside `"${..}"` and in the code of a `///` comment.

- **An import alias is a name of its own.** Where a file imports under an alias, renaming the original leaves the alias alone, and renaming the alias changes only that file.
- **A parameter's labels go with it.** Renaming a parameter also renames every [labeled argument](/docs/reference/expressions/#labeled-arguments) written against it, in every file. For a trait method that happens when the parameter is renamed in the trait's declaration. A parameter renamed in an `impl` changes only that body, because callers label with the trait's names.
- **A capability label is one name across the project.** Renaming `db` in one `with` clause renames it in every function that asks for the same effect under that label, and wherever it is supplied.

Before it offers any edit, the server checks the program as the rename would leave it. A rename is refused, with a message saying why and no file changed, when:

- the new name is not an identifier, is `self` or a reserved word, or is taken, so that a use would mean something else or the program would not compile;
- the name is also text the program reads or writes. A derived `Show`, `Encode` or `Decode` writes out the names of fields and cases, and a `struct({ .. })` schema reads its fields' names as keys;
- the name is one the compiler or the linker looks for, such as `main`, `Show` or an `extern fn`;
- it is a module. Move the file, then change its `module` line and its imports;
- it would edit the standard library, a package in the shared store, or another project's dependency directory. Path dependencies inside the opened folder can be edited;
- a file for another platform, such as `net_windows.kh` on Linux, uses the name. That file is not checked, so the rename could leave it behind;
- the name appears where an error hides what it means, or two files declare its module. Fix the error first.

**Renaming an error type changes the text that names it.** `Raised::type_name` answers the type's declared name, and so do `describe` and `show` for a type without `Show`, and the message for a failure that reaches `main`. The rename is made all the same: look for code or a log search that compares that text.

The server knows only the opened folder. Another project that depends on this one has to be changed by hand.

The server loads the opened project's source files, the standard library, and the dependencies declared in its manifest: git dependencies from the lockfile and the local package store, path dependencies from their directories. It never fetches a package or changes the manifest or lockfile. If a dependency is not installed, it shows a message naming the command to run (`khora check` or `khora install`) and keeps checking everything that does not need it. Restart the server after installing a dependency.

Files under the folder you opened are yours, including path packages vendored inside it, and get diagnostics and edits as usual. Dependency code is not: files in the package store, and path dependencies outside the opened folder, get no diagnostics and no edits. If the opened folder's `khora.toml` cannot be parsed, the server cannot tell which outside files are dependencies, so it treats every file outside the folder as read-only until the manifest is fixed and the server restarted.

The server asks for incremental synchronization, so an edit sends the edit rather than the file.

The installed toolchain is the only server installation you need. Updating or pinning Khora also selects the compiler behavior your editor sees for that project.

## Formatting

Use Khora's formatter rather than editor-specific formatting rules:

```bash
khora fmt .
```

For CI:

```bash
khora fmt . --check
```

Editors that support LSP formatting can delegate format-on-save to `khora lsp`.

## Editor clients

Any editor with a Language Server Protocol client can launch `khora lsp`. The repository ships working configuration for VS Code, Helix and Neovim. Emacs and Sublime Text have LSP snippets in `editors/README.md` that nobody has run; they are a starting point rather than a supported setup. Zed needs an extension compiled to WebAssembly and has none.

The important part is always the same: the project root contains `khora.toml`, `.kh` files are associated with Khora, and the editor starts `khora lsp`.

## AI coding tools

Khora also exposes a compiler-backed MCP server. A coding agent can use it to ask the real Khora compiler about source instead of guessing syntax or type behavior.

The same standard-library index is on the command line as `khora std search <query>`, so it is not an agent-only facility. Both read the compiler's own view of the `std` beside them rather than a checked-in list, which is why neither can describe a version you do not have.

It is optional. Nothing about writing, building or testing correct Khora requires it, and the compiler and language server behave identically whether or not an agent is connected.

For documentation rather than compiler queries, use [llms.txt](/llms.txt) to find pages and [llms-full.txt](/llms-full.txt) to read them together. They cover the version of Khora these pages describe.

A typical MCP client configuration is:

```json
{
  "mcpServers": {
    "khora": {
      "command": "khora",
      "args": ["mcp"]
    }
  }
}
```

As with the language server, the client starts the process for you. You normally do not run `khora mcp` interactively.

## Next

- [Your first Khora project](/docs/getting-started/first-project/) shows the command-line workflow the editor complements.
- The [Language reference](/docs/reference/) covers the language features the server is checking, and is the lookup-oriented companion when you need exact syntax or semantics.
