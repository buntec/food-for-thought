use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use std::time::Duration;

use mlua::{Lua, LuaOptions, StdLib, Value, VmState, chunk::ChunkMode};

use super::{Diagnostic, Hook, Manifest, json::Data};

pub(super) const HEAP: usize = 16 * 1024 * 1024;
pub(super) const TIME: Duration = Duration::from_millis(500);

pub(super) fn sandbox(
    line: Arc<AtomicUsize>,
    deadline: impl Fn() -> bool + 'static,
) -> mlua::Result<Lua> {
    let libraries = StdLib::TABLE | StdLib::STRING | StdLib::MATH | StdLib::UTF8 | StdLib::BIT;
    let lua = Lua::new_with(libraries, LuaOptions::default())?;
    // mlua installs a filesystem-backed require even without the package library.
    for key in [
        "require",
        "loadstring",
        "collectgarbage",
        "print",
        "getfenv",
        "setfenv",
    ] {
        lua.globals().raw_set(key, Value::Nil)?;
    }
    lua.sandbox(true)?;
    lua.set_memory_limit(HEAP)?;
    lua.set_interrupt(move |lua| {
        // Only report plugin locations, never lines in the host error wrapper.
        if let Some(n) = lua
            .inspect_stack(0, |frame| {
                if frame.source().source.as_deref() == Some("=host") {
                    None
                } else {
                    frame.current_line()
                }
            })
            .flatten()
        {
            line.store(n, Ordering::Relaxed);
        }
        if deadline() {
            return Err(mlua::Error::runtime("plugin time limit exceeded"));
        }
        Ok(VmState::Continue)
    });
    Ok(lua)
}

pub(super) fn execute(
    name: &str,
    source: &str,
    hook: Option<Hook>,
    line: Arc<AtomicUsize>,
    bridge: super::worker::Bridge,
    args: &str,
) -> Result<(Manifest, Data), Diagnostic> {
    // Luau treats a literal NUL as end of input and ignores the remaining code.
    if let Some((before, _)) = source.split_once('\0') {
        let number = 1 + before.bytes().filter(|&b| b == b'\n').count();
        return Err(Diagnostic::Other(format!(
            "{number}: unexpected NUL byte in plugin source"
        )));
    }
    let deadline = || bridge.expired();
    let run = || -> mlua::Result<_> {
        let clock = bridge.clone();
        let lua = sandbox(line.clone(), move || clock.expired())?;
        if hook.is_some() {
            super::api::install(&lua)?;
        }
        let mut output = serde_json::Value::Null;
        let value = lua
            .load(source)
            .set_name(format!("@{name}.lua"))
            .set_mode(ChunkMode::Text)
            .call::<Value>(())?;
        let Value::Table(table) = value else {
            return Err(mlua::Error::runtime("plugin must return a table"));
        };
        let manifest = Manifest::parse(name, &table)?;
        if let Some(hook) = hook {
            let key = if matches!(hook, Hook::Source) {
                "fetch"
            } else if matches!(hook, Hook::AssignedTransform) {
                "transform"
            } else {
                hook.key()
            };
            let function = table
                .raw_get::<mlua::Function>(key)
                .map_err(|_| mlua::Error::runtime(format!("missing {key} hook")))?;
            let (Data(config), Data(entry)) =
                serde_json::from_str(args).map_err(mlua::Error::external)?;
            if matches!(hook, Hook::Source | Hook::AssignedTransform) {
                manifest.check_config(&config)?;
            }
            let ctx = super::api::context(&lua, &manifest, bridge.clone(), config)?;
            let value: Value = match hook {
                Hook::Fetch | Hook::Source => function.call(ctx)?,
                Hook::Transform | Hook::AssignedTransform => {
                    function.call((ctx, super::json::decode(&lua, entry)?))?
                }
            };
            output = super::json::encode(value, key)?;
        }
        Ok((manifest, Data(output)))
    };
    let result = run();
    // Protected calls can catch an interrupt or replace its error object.
    if deadline() {
        return Err(Diagnostic::Worker(format!(
            "{}: plugin time limit exceeded",
            line.load(Ordering::Relaxed)
        )));
    }
    result.map_err(|error| {
        if matches!(error, mlua::Error::MemoryError(_)) {
            return Diagnostic::Worker(format!(
                "{}: plugin memory limit exceeded",
                line.load(Ordering::Relaxed)
            ));
        }
        let mut message = error.to_string();
        // Plugin error text and field names may themselves contain file:line
        // strings. Only trust the compiler prefix or Luau's appended stack.
        let prefix = format!("{name}.lua:");
        let parse_line = |text: &str| {
            text.strip_prefix(&prefix)?
                .split_once(':')?
                .0
                .parse::<usize>()
                .ok()
        };
        let location = if let Some(syntax) = message.strip_prefix("syntax error: ") {
            parse_line(syntax)
        } else {
            message
                .rsplit_once("\nstack traceback:\n")
                .and_then(|(_, stack)| {
                    stack
                        .lines()
                        .find_map(|frame| parse_line(frame.trim_start()))
                })
        }
        .unwrap_or_else(|| line.load(Ordering::Relaxed));
        message.truncate(message.floor_char_boundary(4096));
        Diagnostic::Other(format!("{location}: {message}"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restricted_globals() {
        let lua = sandbox(Arc::new(AtomicUsize::new(1)), || false).unwrap();
        lua.load(
            r#"
            assert(io == nil and os == nil and debug == nil and package == nil)
            assert(require == nil and dofile == nil and loadfile == nil and loadstring == nil)
            assert(_G.require == nil and getfenv == nil and setfenv == nil)
            assert(print == nil and collectgarbage == nil and coroutine == nil)
            assert(not pcall(error, "caught"))
            assert(not xpcall(error, tostring, "caught"))
            assert(table.isfrozen(string))
        "#,
        )
        .exec()
        .unwrap();
    }
}
