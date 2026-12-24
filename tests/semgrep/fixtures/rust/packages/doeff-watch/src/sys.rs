// Fixture for doeff-watch-threads-and-poll-have-one-entry: the one file that may call poll.
// Not compiled -- no crate references this file.

fn poll_readable(entry: &mut libc::pollfd) -> i32 {
    unsafe { libc::poll(entry, 1, -1) }
}
