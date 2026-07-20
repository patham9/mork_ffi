use mork::space::{ParDataParser, Space};
use mork_expr::{Expr, ExprZipper};
use mork_frontend::bytestring_parser::{Context, Parser, ParserError};
use std::cell::RefCell;
use std::ffi::CStr;
use std::os::raw::c_char;
use std::sync::{Mutex, OnceLock};

//S-Expression parsing:
static GLOBAL_SPACE: OnceLock<Mutex<Space>> = OnceLock::new();
fn get_space() -> &'static Mutex<Space> {
    GLOBAL_SPACE.get_or_init(|| Mutex::new(Space::new()))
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

//Expects `sexpr` to be a tuple `(<pattern> <template>)`
fn dump_sexpr<W: std::io::Write>(
    s: &Space,
    sexpr: &[u8],
    parsebuf: &mut [u8],
    outbuf: &mut W,
) -> Result<usize, ParserError> {
    let (qexpr, _used) = parse_sexpr(&s, sexpr, parsebuf)?;
    let mut ez = ExprZipper::new(qexpr);
    assert!(ez.next_child());
    let pattern = ez.subexpr();
    assert!(ez.next_child());
    let template = ez.subexpr();
    assert!(!ez.next_child());
    Ok(s.dump_sexpr(pattern, template, outbuf))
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
            //Add S-exprs into the existing Space
            match s.add_all_sexpr(inp) {
                Ok(_) => result = write_output(&mut outbuf, b"OK: loaded"),
                Err(_) => result = write_output(&mut outbuf, b"ERR: load failed"),
            }
        } else if cmd.eq_ignore_ascii_case(b"remove-atoms") {
            let mut s = match space.lock() {
                Ok(g) => g,
                Err(_) => {
                    result = write_output(&mut outbuf, b"ERR: space poisoned");
                    return;
                }
            };
            //Remove S-exprs from the existing Space
            match s.remove_all_sexpr(inp) {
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
            let num = std::str::from_utf8(inp)
                .ok()
                .and_then(|s| s.trim().parse::<usize>().ok())
                .unwrap_or(1);
            //Load S-exprs into the existing Space
            s.metta_calculus(num);
            result = write_output(&mut outbuf, b"OK: executed");
        } else if cmd.eq_ignore_ascii_case(b"get-atoms") {
            let s = match space.lock() {
                Ok(g) => g,
                Err(_) => {
                    result = write_output(&mut outbuf, b"ERR: space poisoned");
                    return;
                }
            };
            outbuf.clear();
            if let Err(_) = s.dump_all_sexpr(&mut *outbuf) {
                result = write_output(&mut outbuf, b"ERR: dump failed");
                return;
            }
            result = output_existing_buffer(&outbuf);
        } else if cmd.eq_ignore_ascii_case(b"match") {
            let s = match space.lock() {
                Ok(g) => g,
                Err(_) => {
                    result = write_output(&mut outbuf, b"ERR: space poisoned");
                    return;
                }
            };
            let mut parsebuf = [0u8; 4096];
            outbuf.clear();
            //Now dump the query results into the outbut buffer:
            match dump_sexpr(&s, inp, &mut parsebuf, &mut *outbuf) {
                Ok(_) => result = output_existing_buffer(&outbuf),
                Err(_) => result = write_output(&mut outbuf, b"ERR: parse failed"),
            }
        } else {
            result = null_buffer();
        }
    });
    result
}
