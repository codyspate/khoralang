#!/usr/bin/env python3
"""plugin-mutants.py NAME -- apply mutant NAME to the tree, saving originals; `plugin-mutants.py restore` puts them back.

Each mutant disables one check that keeps a plugin inside its grant, so the
test that guards it goes red. Run one at a time: apply, rebuild what the
mutant names, run the named tests, restore. Never while another suite runs.

  host      -- nothing to rebuild by hand; nextest rebuilds the test binary
  compiler  -- `cargo build --features llvm --bin khora` first
  std       -- nothing to rebuild; the compiler reads `std` when it runs

A mutant whose `old` is None creates the file `path` as a copy of `new`, a
path in the tree; `restore` deletes it again.
"""
import os, shutil, sys

TREE = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
SAVE = os.path.join(os.environ.get("TMPDIR", "/tmp"), "khora-plugin-mutant-save")
HOST = "packages/plugin-host/host/src/lib.rs"

# name -> (file, old, new, tests that must go red (a nextest filter), what to rebuild)
MUTANTS = {
    # A plugin path is resolved against the whole file system, not beneath
    # a granted directory: the grant check is gone.
    # Every path is resolved beneath `/`, whatever the grant says.
    "nogrant": (HOST,
                "fn resolve<'a>(grant: &'a Grant, path: &'a str) -> Option<(&'a Dir, &'a str)> {\n",
                "fn resolve<'a>(grant: &'a Grant, path: &'a str) -> Option<(&'a Dir, &'a str)> {\n    static ROOT: std::sync::OnceLock<Dir> = std::sync::OnceLock::new();\n    let root: &'static Dir = ROOT.get_or_init(|| Dir::open_ambient_dir(\"/\", cap_std::ambient_authority()).expect(\"/\"));\n    if !grant.reads.is_empty() || grant.reads.is_empty() {\n        return Some((root, path.trim_start_matches('/')));\n    }\n",
                "binary(plugins) & (test(outside_the_grant) | test(absolute_path) | test(each_instance))", "host"),
    # Opened with the host's own authority from the granted directory's
    # path, so `..` and a symbolic link leading out are followed.
    "nobeneath": (HOST,
                  "    let file = dir.open_with(rest, &options)?;",
                  "    let file = std::fs::File::open(format!(\"/proc/self/fd/{}/{}\", std::os::fd::AsRawFd::as_raw_fd(dir), rest)).map(cap_std::fs::File::from_std)?;\n    let _ = &options;",
                  "binary(plugins) & (test(dot_dot) | test(symlink))", "host"),
    # The environment comes from this process rather than the grant's map.
    "ambientenv": (HOST,
                   "            let Some(value) = caller.data().grant.env.get(&name).cloned() else {",
                   "            let Some(value) = caller.data().grant.env.get(&name).cloned().or_else(|| std::env::var(&name).ok()) else {",
                   "binary(plugins) & test(did_not_show)", "host"),
    # `open` is in the world the host defines and accepts.
    "openworld": (HOST,
                  "pub const PLUGIN_WORLD: &[HostImport] = &[\n",
                  "pub const PLUGIN_WORLD: &[HostImport] = &[\n    HostImport { name: \"open\", params: &[WasmType::I32, WasmType::I32], result: Some(WasmType::I32) },\n",
                  "binary(plugins) & (test(importing_open) | test(agree_on_the_world))", "host"),
    # An import's signature is not compared.
    "nosignature": (HOST,
                    "        if !fits {\n            return Err(Error::Refused(",
                    "        if !fits && fits {\n            return Err(Error::Refused(",
                    "binary(plugins) & test(forged_signature)", "host"),
    # The range a host function reads or writes is not checked against the
    # plugin's memory: the end may pass it.
    "nobounds": (HOST,
                 "        Some(end) if end <= size => Ok(start..end),",
                 "        Some(end) => Ok(start..end.min(size).max(start.min(size))),",
                 "binary(plugins) & test(past_the_plugins_memory)", "host"),
    # A negative length is cast, not refused.
    "negativelength": (HOST,
                       "    let Ok(len) = usize::try_from(len) else {\n        return Err(format!(\"{len} is not a length\"));\n    };",
                       "    let len = len as usize;",
                       "binary(plugins) & test(negative_length)", "host"),
    # No deadline: the tick never says the time is up.
    "nodeadline": (HOST,
                   "    if state.elapsed >= state.limit {",
                   "    if false && state.elapsed >= state.limit {",
                   "binary(plugins) & test(spinning)", "host"),
    # The grant's cap is not the one applied. Eight times it, not none: with
    # no cap at all the plugin grows toward wasm32's 4 GB inside its deadline,
    # which is this test's host running out of memory rather than the test
    # going red.
    "nocap": (HOST,
              "                .memory_size(grant.memory)\n",
              "                .memory_size(grant.memory * 8)\n",
              "binary(plugins) & test(memory_cap)", "host"),
    # A trapped instance may be called again.
    "nospent": (HOST,
                "            Err(e) => {\n                self.spent = true;",
                "            Err(e) => {",
                "binary(plugins) & test(trapping)", "host"),
    # wasmtime installs its signal handlers, as by default.
    "signals": (HOST,
                "        config.signals_based_traps(false);",
                "        config.signals_based_traps(true);",
                "package(khora-plugin-host)", "host"),
    # wasmtime's default 2 GiB reservation for growth, per instance.
    "reserve": (HOST,
                "        config.memory_reservation_for_growth(GROWTH_ROOM);\n",
                "",
                "binary(review_probes) & test(eight_instances)", "host"),
    # No table limit: `table.grow` is bounded only by the host's heap.
    "notables": (HOST,
                 "                .table_elements(TABLE_ELEMENTS)\n",
                 "",
                 "binary(review_probes) & (test(table_grow) | test(table_grows) | test(initial_table))", "host"),
    # A granted path is opened blocking, as `Dir::open` does.
    "blocking": (HOST,
                 "        options.custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY);",
                 "        options.custom_flags(libc::O_NOCTTY);",
                 "binary(review_probes) & test(fifo)", "host"),
    # A plugin does not keep the deadline clock alive.
    "clockless": (HOST,
                  "_clock: self.clock.clone() })",
                  "_clock: Arc::new(Clock) })",
                  "binary(review_probes) & test(outliving)", "host"),
    # A failed mmap is reported as the module being refused.
    "resourcesasrefused": (HOST,
                           "        if out_of_resources(&e) {",
                           "        if out_of_resources(&e) && false {",
                           "binary(review_probes) & test(out_of_address)", "host"),
    # A deadline's tick count is truncated, as `as u64` does.
    "tickcast": (HOST,
                 "        let ticks = u64::try_from(grant.deadline.as_millis().div_ceil(TICK.as_millis()))\n            .map_or(NEVER, |ticks| ticks.saturating_add(1).min(NEVER));",
                 "        let ticks = grant.deadline.as_millis().div_ceil(TICK.as_millis()) as u64;",
                 "binary(review_probes) & test(enormous_deadline)", "host"),
    # A deadline saturates at `u64::MAX`, which wraps when wasmtime adds it
    # to the current epoch: a deadline already past.
    "wrapdeadline": (HOST,
                     "pub const NEVER: u64 = u64::MAX / 2;",
                     "pub const NEVER: u64 = u64::MAX;",
                     "binary(review_probes) & test(enormous_deadline)", "host"),
    # No room reserved for growth: every 64 KiB grow is a copy.
    "nogrowthroom": (HOST,
                     "        config.memory_reservation_for_growth(GROWTH_ROOM);\n",
                     "        config.memory_reservation_for_growth(0);\n",
                     "binary(review_probes) & test(not_quadratic)", "host"),
    # A memory64 module is accepted.
    "memory64": (HOST,
                 "        config.wasm_memory64(false);\n",
                 "",
                 "binary(review_probes) & test(64_bit_memory)", "host"),
    # A refused grow from an earlier call still explains this one's trap.
    "stalerefusal": (HOST,
                     "        state.limits.refused = false;\n        state.limits.refused_table = false;\n",
                     "        let _ = &state.limits;\n",
                     "binary(review_probes) & test(survived_refusal)", "host"),
    # A deadline of `n` ticks is armed as `n`, which can fire a tick early.
    "earlytick": (HOST,
                  "            .map_or(NEVER, |ticks| ticks.saturating_add(1).min(NEVER));",
                  "            .map_or(NEVER, |ticks| ticks.min(NEVER));",
                  "binary(review_probes) & test(never_early)", "host"),
    # `load` is not guarded: a start function swaps the alternate stack.
    "loadstack": (HOST,
                  "        let alternate = AlternateStack::kept();\n        let instantiated",
                  "        let alternate = ();\n        let instantiated",
                  "binary(review_probes) & test(start_function)", "host"),
    # A disabled stack is restored with the size the kernel reported. Red
    # only where the kernel refuses that size (macOS); on Linux it stays
    # green, so the Linux run does not include it.
    "disabledsize": (HOST,
                     "                saved.ss_size = libc::MINSIGSTKSZ;\n",
                     "",
                     "binary(review_probes) & test(disabled_alternate)", "host"),
    # The alternate signal stack is not put back after a call.
    "altstack": (HOST,
                 "        let _alternate = AlternateStack::kept();\n",
                 "",
                 "package(khora-plugin-host) & test(alternate_signal)", "host"),
    # The plugin target links with every undefined symbol allowed.
    "allowall": ("crates/khora-codegen-llvm/src/toolchain.rs",
                 "        cmd.arg(format!(\"--allow-undefined-file={}\", world.display()));",
                 "        cmd.arg(\"--allow-undefined\");\n        let _ = &world;",
                 "binary(plugins) & test(refused_at_link)", "compiler"),
    # The plugin's exports are not entries: no exemption at all on the
    # plugin target (every forge is refused, the legitimate one too).
    "noentries": ("crates/khora-types/src/forging.rs",
                  "        if entries.as_ref().is_some_and(|exports| exports.contains(name)) {\n            continue;\n        }",
                  "",
                  "binary(plugin_forging) & test(export_may_make)", "compiler"),
    # The plugin target exempts the whole package, as a native build does.
    "wholepackage": ("crates/khora-types/src/forging.rs",
                     "        if !khora_db::is_plugin_target() || is_standard_library(db, file) {",
                     "        if true {",
                     "binary(plugin_forging) & test(helper_inside)", "compiler"),
    # Anybody may declare a `khora_host_*` function.
    "hostimport": ("crates/khora-types/src/imports.rs",
                   "        if name.starts_with(\"khora_host_\") && !crate::standard_library::is_std_file(db, file) {",
                   "        if name.starts_with(\"khora_host_\") && !crate::standard_library::is_std_file(db, file) && false {",
                   "binary(plugin_forging) & test(only_std_declares)", "compiler"),
    # A dependency's `pub extern fn`s are entry points too: the slip the
    # reviewer named, "exports are entries" read for every package.
    "depexports": ("crates/khora-types/src/forging.rs",
                   "        Some(plugin_exports(db, file))\n    } else {\n        None",
                   "        Some(plugin_exports(db, file))\n    } else if khora_db::is_plugin_target() {\n        Some(plugin_exports(db, file))\n    } else {\n        None",
                   "binary(plugin_forging) & test(dependency_may_not)", "compiler"),
    # A dependency's `pub extern fn` is published from the plugin.
    "publishdeps": ("crates/khora-codegen-llvm/src/backend/driver.rs",
                    "    let plugin = khora_db::is_plugin_target();\n    let exports",
                    "    let plugin = false;\n    let exports",
                    "binary(plugins) & test(not_a_plugin_export)", "compiler"),
    # An export calling an export that makes a capability is allowed.
    "innerentries": ("crates/khora-types/src/forging.rs",
                     "    let forging = if entries.is_some() { forging_exports(db) } else { Vec::new() };",
                     "    let forging: Vec<(ModulePath, String)> = Vec::new();",
                     "binary(plugin_forging) & (test(through_an_export) | test(export_that_makes))", "compiler"),
    # The export check compares the local spelling: an aliased import of a
    # capability-making export passes.
    "aliasname": ("crates/khora-types/src/forging.rs",
                  "            let (home, declared) = declared_as(scope, module, called);",
                  "            let (home, declared) = (module.clone(), called.clone());\n            let _ = scope;",
                  "binary(plugin_forging) & test(renamed_import_of_an_export)", "compiler"),
    # `KHORA_TARGET=plugin` selects the plugin's std but not its rule.
    "barefamily": ("crates/khora-db/src/lib.rs",
                   "Some(PLUGIN_TRIPLE | \"plugin\"))",
                   "Some(PLUGIN_TRIPLE))",
                   "binary(plugin_family)", "compiler"),
    # The plugin target has the raw network: a `socket_plugin.kh`.
    "socketplugin": ("std/net/socket_plugin.kh", None, "std/net/socket_linux.kh",
                     "binary(plugins) & test(raw_network)", "std"),
    # And HTTP and processes.
    "httpplugin": ("std/net/http_plugin.kh", None, "scripts/plugin-mutants/http_plugin.kh",
                   "binary(plugins) & test(http_and_processes)", "std"),
    # A negative length is cast, and the bounds check, which would still
    # refuse it, is the next line: what the guard alone protects.
    "negativeany": (HOST,
                    "    let Ok(len) = usize::try_from(len) else {\n        return Err(format!(\"{len} is not a length\"));\n    };",
                    "    let len = (len as usize) & 0xffff;",
                    "binary(plugins) & test(negative_length)", "host"),
}

CREATED = os.path.join(SAVE, ".created")

def main():
    what = sys.argv[1]
    if what == "check":
        # Every anchor matches exactly once, so no mutant can silently stop
        # applying when the code it targets is rewritten.
        bad = 0
        for k, (path, old, new, _, _) in MUTANTS.items():
            if old is None:
                if not os.path.exists(os.path.join(TREE, new)):
                    print(f"{k}: source {new} missing"); bad += 1
                continue
            n = open(os.path.join(TREE, path), encoding="utf-8").read().count(old)
            if n != 1:
                print(f"{k}: anchor matches {n} times in {path}"); bad += 1
        if bad:
            sys.exit(f"{bad} mutant(s) would not apply")
        print(f"ok    every one of {len(MUTANTS)} mutants applies")
        return
    if what == "list":
        for k, v in MUTANTS.items():
            print(k, v[4], v[3])
        return
    if what == "restore":
        if not os.path.isdir(SAVE):
            print("nothing saved"); return
        if os.path.exists(CREATED):
            for rel in open(CREATED).read().split():
                os.remove(os.path.join(TREE, rel))
                print("removed", rel)
            os.remove(CREATED)
        for root, _, files in os.walk(SAVE):
            for f in files:
                src = os.path.join(root, f)
                rel = os.path.relpath(src, SAVE)
                shutil.copyfile(src, os.path.join(TREE, rel))
                print("restored", rel)
        shutil.rmtree(SAVE)
        return
    if os.path.isdir(SAVE):
        sys.exit("a mutant is already applied; restore first")
    path, old, new, test, build = MUTANTS[what]
    full = os.path.join(TREE, path)
    if old is None:
        if os.path.exists(full):
            sys.exit(f"{what}: {path} already exists")
        os.makedirs(SAVE)
        open(CREATED, "w").write(path)
        shutil.copyfile(os.path.join(TREE, new), full)
        print(f"applied {what}: created {path}; rebuild: {build}; expect red: {test}")
        return
    text = open(full, encoding="utf-8").read()
    if text.count(old) != 1:
        sys.exit(f"{what}: anchor matches {text.count(old)} times in {path}")
    saved = os.path.join(SAVE, path)
    os.makedirs(os.path.dirname(saved), exist_ok=True)
    shutil.copyfile(full, saved)
    open(full, "w", encoding="utf-8").write(text.replace(old, new))
    print(f"applied {what} to {path}; rebuild: {build}; expect red: {test}")

main()
