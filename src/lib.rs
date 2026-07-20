use mork::space::{ParDataParser, Space};
use mork_expr::{Expr, ExprZipper};
use mork_frontend::bytestring_parser::{Context, Parser, ParserError};
use std::cell::RefCell;
use std::ffi::CStr;
use std::os::raw::c_char;
use std::sync::{Mutex, OnceLock};

struct MorkState {
    space: Space,
    pending_atoms: Vec<u8>,
}

//S-Expression parsing:
static GLOBAL_SPACE: OnceLock<Mutex<MorkState>> = OnceLock::new();
fn get_space() -> &'static Mutex<MorkState> {
    GLOBAL_SPACE.get_or_init(|| {
        Mutex::new(MorkState {
            space: Space::new(),
            pending_atoms: Vec::with_capacity(64 * 1024),
        })
    })
}

#[repr(C)]
pub struct RustBuffer {
    ptr: *const c_char,
    len: usize,
}

//Reusable output buffer for each thread:
thread_local! {
    static OUTBUF: RefCell<Vec<u8>> = RefCell::new(Vec::with_capacity(64 * 1024));
}

//S-Expression parsing:
fn parse_sexpr(s: &Space, r: &[u8], buf: &mut [u8]) -> Result<(Expr, usize), ParserError> {
    let mut it = Context::new(r);
    let mut parser = ParDataParser::new(&s.sm);
    let mut ez = ExprZipper::new(Expr {
        ptr: buf.as_mut_ptr(),
    });
    parser.sexpr(&mut it, &mut ez).map(|_| {
        (
            Expr {
                ptr: buf.as_mut_ptr(),
            },
            ez.loc,
        )
    })
}

//Expects `sexpr` to be a tuple `(<pattern> <template>)`.
fn parse_query(
    s: &Space,
    sexpr: &[u8],
    parsebuf: &mut [u8],
) -> Result<Option<(Expr, Expr)>, ParserError> {
    let (qexpr, _used) = parse_sexpr(s, sexpr, parsebuf)?;
    let mut ez = ExprZipper::new(qexpr);
    if !ez.next_child() {
        return Ok(None);
    }
    let pattern = ez.subexpr();
    if !ez.next_child() {
        return Ok(None);
    }
    let template = ez.subexpr();
    if ez.next_child() {
        return Ok(None);
    }
    Ok(Some((pattern, template)))
}

fn write_output(outbuf: &mut Vec<u8>, bytes: &[u8]) -> RustBuffer {
    outbuf.clear();
    outbuf.extend_from_slice(bytes);
    output_existing_buffer(outbuf)
}

fn output_existing_buffer(outbuf: &Vec<u8>) -> RustBuffer {
    RustBuffer {
        ptr: outbuf.as_ptr() as *const c_char,
        len: outbuf.len(),
    }
}

fn null_buffer() -> RustBuffer {
    RustBuffer {
        ptr: std::ptr::null(),
        len: 0,
    }
}

fn queue_atom(state: &mut MorkState, atom: &[u8]) {
    state.pending_atoms.extend_from_slice(atom);
    state.pending_atoms.push(b'\n');
}

fn flush_pending_atoms(state: &mut MorkState) -> Result<(), ()> {
    if state.pending_atoms.is_empty() {
        return Ok(());
    }
    let pending = std::mem::take(&mut state.pending_atoms);
    match state.space.add_all_sexpr(&pending) {
        Ok(_) => Ok(()),
        Err(_) => {
            state.pending_atoms = pending;
            Err(())
        }
    }
}

//Foreign Funcion Interface:
#[no_mangle]
pub extern "C" fn rust_mork(command: *const c_char, input: *const c_char) -> RustBuffer {
    if command.is_null() || input.is_null() {
        return null_buffer();
    }
    let cmd = unsafe { CStr::from_ptr(command) }.to_bytes();
    let inp = unsafe { CStr::from_ptr(input) }.to_bytes();
    let mut result = null_buffer();
    OUTBUF.with(|cell| {
        let mut outbuf = cell.borrow_mut();
        let space = get_space();
        if cmd.eq_ignore_ascii_case(b"add-atoms") {
            let mut s = match space.lock() {
                Ok(g) => g,
                Err(_) => {
                    result = write_output(&mut outbuf, b"ERR: space poisoned");
                    return;
                }
            };
            if flush_pending_atoms(&mut s).is_err() {
                result = write_output(&mut outbuf, b"ERR: load failed");
                return;
            }
            //Add S-exprs into the existing Space
            match s.space.add_all_sexpr(inp) {
                Ok(_) => result = write_output(&mut outbuf, b"OK: loaded"),
                Err(_) => result = write_output(&mut outbuf, b"ERR: load failed"),
            }
        } else if cmd.eq_ignore_ascii_case(b"queue-atom") {
            let mut s = match space.lock() {
                Ok(g) => g,
                Err(_) => {
                    result = write_output(&mut outbuf, b"ERR: space poisoned");
                    return;
                }
            };
            queue_atom(&mut s, inp);
            result = write_output(&mut outbuf, b"OK: queued");
        } else if cmd.eq_ignore_ascii_case(b"remove-atoms") {
            let mut s = match space.lock() {
                Ok(g) => g,
                Err(_) => {
                    result = write_output(&mut outbuf, b"ERR: space poisoned");
                    return;
                }
            };
            if flush_pending_atoms(&mut s).is_err() {
                result = write_output(&mut outbuf, b"ERR: load failed");
                return;
            }
            //Remove S-exprs from the existing Space
            match s.space.remove_all_sexpr(inp) {
                Ok(_) => result = write_output(&mut outbuf, b"OK: loaded"),
                Err(_) => result = write_output(&mut outbuf, b"ERR: load failed"),
            }
        } else if cmd.eq_ignore_ascii_case(b"mm2-exec") {
            let mut s = match space.lock() {
                Ok(g) => g,
                Err(_) => {
                    result = write_output(&mut outbuf, b"ERR: space poisoned");
                    return;
                }
            };
            if flush_pending_atoms(&mut s).is_err() {
                result = write_output(&mut outbuf, b"ERR: load failed");
                return;
            }
            let num = std::str::from_utf8(inp)
                .ok()
                .and_then(|s| s.trim().parse::<usize>().ok())
                .unwrap_or(1);
            //Load S-exprs into the existing Space
            s.space.metta_calculus(num);
            result = write_output(&mut outbuf, b"OK: executed");
        } else if cmd.eq_ignore_ascii_case(b"flush") {
            let mut s = match space.lock() {
                Ok(g) => g,
                Err(_) => {
                    result = write_output(&mut outbuf, b"ERR: space poisoned");
                    return;
                }
            };
            match flush_pending_atoms(&mut s) {
                Ok(_) => result = write_output(&mut outbuf, b"OK: flushed"),
                Err(_) => result = write_output(&mut outbuf, b"ERR: load failed"),
            }
        } else if cmd.eq_ignore_ascii_case(b"get-atoms") {
            let mut s = match space.lock() {
                Ok(g) => g,
                Err(_) => {
                    result = write_output(&mut outbuf, b"ERR: space poisoned");
                    return;
                }
            };
            if flush_pending_atoms(&mut s).is_err() {
                result = write_output(&mut outbuf, b"ERR: load failed");
                return;
            }
            outbuf.clear();
            if let Err(_) = s.space.dump_all_sexpr(&mut *outbuf) {
                result = write_output(&mut outbuf, b"ERR: dump failed");
                return;
            }
            result = output_existing_buffer(&outbuf);
        } else if cmd.eq_ignore_ascii_case(b"match") {
            let mut s = match space.lock() {
                Ok(g) => g,
                Err(_) => {
                    result = write_output(&mut outbuf, b"ERR: space poisoned");
                    return;
                }
            };
            if flush_pending_atoms(&mut s).is_err() {
                result = write_output(&mut outbuf, b"ERR: load failed");
                return;
            }
            let mut parsebuf = [0u8; 4096];
            let (pattern, template) = match parse_query(&s.space, inp, &mut parsebuf) {
                Ok(Some(parts)) => parts,
                Ok(None) => {
                    result = write_output(&mut outbuf, b"ERR: invalid query tuple");
                    return;
                }
                Err(_) => {
                    result = write_output(&mut outbuf, b"ERR: parse failed");
                    return;
                }
            };
            outbuf.clear();
            //Now dump the query results into the outbut buffer:
            s.space.dump_sexpr(pattern, template, &mut *outbuf);
            result = output_existing_buffer(&outbuf);
        } else {
            result = null_buffer();
        }
    });
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queued_atoms_are_loaded_together_on_flush() {
        let mut state = MorkState {
            space: Space::new(),
            pending_atoms: Vec::new(),
        };
        queue_atom(&mut state, b"(friend sam tim)");
        queue_atom(&mut state, b"(friend sam joe)");

        let mut before = Vec::new();
        state.space.dump_all_sexpr(&mut before).unwrap();
        assert!(before.is_empty());

        flush_pending_atoms(&mut state).unwrap();
        let mut after = Vec::new();
        state.space.dump_all_sexpr(&mut after).unwrap();
        let after = String::from_utf8(after).unwrap();
        assert!(after.contains("(friend sam tim)\n"));
        assert!(after.contains("(friend sam joe)\n"));
        assert!(state.pending_atoms.is_empty());
    }

    #[test]
    fn match_queries_require_exactly_pattern_and_template() {
        let space = Space::new();
        let mut buffer = [0u8; 4096];

        assert!(
            parse_query(&space, b"((friend $x) (friend $x))", &mut buffer)
                .unwrap()
                .is_some()
        );
        assert!(parse_query(&space, b"(friend)", &mut buffer)
            .unwrap()
            .is_none());
        assert!(
            parse_query(&space, b"((friend $x) (friend $x) extra)", &mut buffer)
                .unwrap()
                .is_none()
        );
    }
}
