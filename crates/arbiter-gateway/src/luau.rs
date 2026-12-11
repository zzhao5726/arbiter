use std::time::Instant;

use mlua::{Lua, VmState};

pub(crate) fn new_sandbox(deadline: Instant, memory_limit: usize) -> mlua::Result<Lua> {
    let lua = Lua::new();
    lua.set_memory_limit(memory_limit)?;
    lua.sandbox(true)?;
    lua.set_interrupt(move |_| {
        if Instant::now() >= deadline {
            Ok(VmState::Yield)
        } else {
            Ok(VmState::Continue)
        }
    });
    Ok(lua)
}
