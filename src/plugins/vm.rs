use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use mlua::{ChunkMode, Lua, LuaOptions, StdLib, Value, VmState};

use super::{Hook, Manifest};

const HEAP: usize = 16 * 1024 * 1024;
const TIME: Duration = Duration::from_millis(500);

fn sandbox(line: Rc<Cell<usize>>) -> mlua::Result<Lua> {
    let libraries = StdLib::TABLE | StdLib::STRING | StdLib::MATH | StdLib::UTF8 | StdLib::BIT;
    let lua = Lua::new_with(libraries, LuaOptions::default())?;
    // mlua installs a filesystem-backed require even without the package library.
    // Remove protected calls so a plugin can't swallow a resource error.
    for key in [
        "require",
        "loadstring",
        "collectgarbage",
        "print",
        "getfenv",
        "setfenv",
        "pcall",
        "xpcall",
    ] {
        lua.globals().raw_set(key, Value::Nil)?;
    }
    lua.sandbox(true)?;
    lua.set_memory_limit(HEAP)?;
    let deadline = Instant::now() + TIME;
    lua.set_interrupt(move |lua| {
        if let Some(n) = lua.inspect_stack(0, |frame| frame.current_line()).flatten() {
            line.set(n);
        }
        if Instant::now() >= deadline {
            return Err(mlua::Error::runtime("plugin time limit exceeded"));
        }
        Ok(VmState::Continue)
    });
    Ok(lua)
}

// The parent enforces a separate wall deadline, including compilation and
// native library calls where the VM cannot run an interrupt.
pub(super) fn execute(name: &str, source: &str, hook: Option<Hook>) -> Result<Manifest, String> {
    let line = Rc::new(Cell::new(1));
    let run = || -> mlua::Result<Manifest> {
        let lua = sandbox(line.clone())?;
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
            let function = table
                .raw_get::<mlua::Function>(hook.key())
                .map_err(|_| mlua::Error::runtime(format!("missing {} hook", hook.key())))?;
            let ctx = lua.create_table()?;
            match hook {
                Hook::Fetch => function.call::<()>(ctx)?,
                Hook::Transform => function.call::<()>((ctx, lua.create_table()?))?,
            }
        }
        Ok(manifest)
    };
    run().map_err(|error| {
        let mut message = match error {
            mlua::Error::MemoryError(_) => "plugin memory limit exceeded".to_owned(),
            _ => error.to_string(),
        };
        message.truncate(message.floor_char_boundary(4096));
        // Native errors and syntax errors can occur between interrupts.
        let location = message
            .split_once(&format!("{name}.lua:"))
            .and_then(|(_, rest)| rest.split_once(':'))
            .and_then(|(number, _)| number.parse::<usize>().ok())
            .unwrap_or(line.get());
        format!("{location}: {message}")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restricted_globals() {
        let lua = sandbox(Rc::new(Cell::new(1))).unwrap();
        lua.load(
            r#"
            assert(io == nil and os == nil and debug == nil and package == nil)
            assert(require == nil and dofile == nil and loadfile == nil and loadstring == nil)
            assert(_G.require == nil and getfenv == nil and setfenv == nil)
            assert(print == nil and collectgarbage == nil and coroutine == nil)
            assert(pcall == nil and xpcall == nil)
            assert(table.isfrozen(string))
        "#,
        )
        .exec()
        .unwrap();
    }
}
