//! The request a fiber is answering, for the line a trap prints.
//!
//! **What this prevents: a trap nobody can place.** A contained trap says what
//! happened and on which fiber. By the time somebody reads it the request is
//! over, so running again with a backtrace helps only if they know what to
//! ask for, and a fiber's number does not tell them.
//!
//! The router names the method the client sent and the route as the program
//! mounted it: `GET /items/:id`. **Never the path or the query**, which hold
//! what a client chose, a token among it.
//!
//! On the fiber rather than the thread for the reason at the top of
//! [`crate::current`]. A fiber that a handler spawns is not named: it may
//! outlive the request, and copying the name would cost every spawn.
//!
//! What it costs: two uncontended locks and a copy of some twenty bytes per
//! request, into a buffer that the fiber keeps for its next one.

use crate::current::current;

/// A request has arrived, asked with this method. Its route is not known yet,
/// so a trap does not name it.
///
/// # Safety
///
/// `method` must address `length` readable bytes, or `length` be zero.
///
/// SHARE: copies bytes out; takes no Khora object.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn khora_request_begin(method: *const u8, length: i64) {
    // SAFETY: the caller's contract is `text`'s.
    let method = unsafe { text(method, length) };
    current(|fiber| {
        let mut held = fiber.request().lock().unwrap_or_else(|held| held.into_inner());
        held.name.clear();
        held.name.push_str(&method);
        held.routed = false;
    });
}

/// The route the request begun on this fiber matched.
///
/// # Safety
///
/// `route` must address `length` readable bytes, or `length` be zero.
///
/// SHARE: copies bytes out; takes no Khora object.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn khora_request_route(route: *const u8, length: i64) {
    // SAFETY: the caller's contract is `text`'s.
    let route = unsafe { text(route, length) };
    current(|fiber| {
        let mut held = fiber.request().lock().unwrap_or_else(|held| held.into_inner());
        held.name.push(' ');
        held.name.push_str(&route);
        held.routed = true;
    });
}

/// The request has been answered, or given up.
#[unsafe(no_mangle)]
pub extern "C" fn khora_request_end() {
    current(|fiber| {
        fiber.request().lock().unwrap_or_else(|held| held.into_inner()).routed = false;
    });
}

/// What a fiber is answering.
#[derive(Default)]
pub(crate) struct Request {
    /// The method, and once it is known the route after a space.
    name: String,
    /// Whether `name` is whole and its request still being answered.
    routed: bool,
}

/// ` in GET /items/:id`, or nothing on a fiber that is answering no request.
pub(crate) fn in_which_request() -> String {
    current(|fiber| {
        let held = fiber.request().lock().unwrap_or_else(|held| held.into_inner());
        if held.routed { format!(" in {}", held.name) } else { String::new() }
    })
}

/// The bytes at `at` as text.
///
/// # Safety
///
/// `at` must address `length` readable bytes that nothing writes meanwhile,
/// or `length` be zero or less.
unsafe fn text<'a>(at: *const u8, length: i64) -> std::borrow::Cow<'a, str> {
    let length = usize::try_from(length).unwrap_or(0);
    if at.is_null() || length == 0 {
        return "".into();
    }
    // SAFETY: not null, a length above zero, and the caller's promise that
    // this much is readable and stays as it is.
    String::from_utf8_lossy(unsafe { std::slice::from_raw_parts(at, length) })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn begin(method: &str) {
        // SAFETY: a live string and its own length.
        unsafe { khora_request_begin(method.as_ptr(), method.len() as i64) };
    }

    fn route(pattern: &str) {
        // SAFETY: a live string and its own length.
        unsafe { khora_request_route(pattern.as_ptr(), pattern.len() as i64) };
    }

    /// A name left over from the request before is worse than none: it sends
    /// the reader to code that did not trap.
    #[test]
    fn a_request_is_named_from_its_route_to_its_end() {
        assert_eq!(in_which_request(), "");
        begin("GET");
        assert_eq!(in_which_request(), "", "no route yet");
        route("/items/:id");
        assert_eq!(in_which_request(), " in GET /items/:id");
        khora_request_end();
        assert_eq!(in_which_request(), "", "answered");
        begin("POST");
        assert_eq!(in_which_request(), "", "the next one, not routed");
        route("/");
        assert_eq!(in_which_request(), " in POST /");
        khora_request_end();
    }
}
