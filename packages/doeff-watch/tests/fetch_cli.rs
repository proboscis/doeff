//! `--fetch` through the real binary: a loopback registry stands in for the OCI registry, and the job is a `#!` script the registry serves.
//! The cases are the card's: a good fetch runs the placed file with the words after `--`; the same digest is not fetched twice; a digest
//! mismatch, an unreachable registry, a file that cannot run and a blob over the size limit start nothing and end non-zero with a reason line.

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::thread;

const WATCH: &str = env!("CARGO_BIN_EXE_doeff-watch");

fn sha256_hex(bytes: &[u8]) -> String {
    let mut child = Command::new("sha256sum").arg("-").stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).spawn().unwrap();
    child.stdin.take().unwrap().write_all(bytes).unwrap();
    let text = String::from_utf8(child.wait_with_output().unwrap().stdout).unwrap();
    text.split_whitespace().next().unwrap().to_string()
}

/// A registry that answers every connection with `answer` and counts the connections.
fn registry(answer: Vec<u8>) -> (String, Arc<AtomicU32>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap().to_string();
    let calls = Arc::new(AtomicU32::new(0));
    let counted = Arc::clone(&calls);
    thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            counted.fetch_add(1, Ordering::SeqCst);
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                    break;
                }
            }
            let _ = stream.write_all(&answer);
        }
    });
    (address, calls)
}

fn answer_with(body: &[u8]) -> Vec<u8> {
    let mut answer = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", body.len()).into_bytes();
    answer.extend_from_slice(body);
    answer
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("doeff-watch-cli-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn run(address: &str, digest: &str, store: &Path, job_words: &[&str]) -> Output {
    // Keep stdin open like a live worker: doeff-watch treats EOF on stdin as the worker vanishing and stops the job.
    let mut child = Command::new(WATCH)
        .args(["2", "--fetch", &format!("{address}/jobs@sha256:{digest}"), "--binaries-dir"])
        .arg(store)
        .arg("--")
        .args(job_words)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let _owner_stdin = child.stdin.take();
    child.wait_with_output().unwrap()
}

#[test]
fn a_fetched_script_runs_with_the_words_after_the_dashes_and_the_same_digest_is_fetched_once() {
    let script = b"#!/bin/sh\necho \"ran:$1\" > \"$2\"\n";
    let digest = sha256_hex(script);
    let (address, calls) = registry(answer_with(script));
    let dir = scratch("good");
    let marker = dir.join("marker");
    let store = dir.join("binaries");
    for round in 1..=2 {
        let out = run(&address, &digest, &store, &["hello", marker.to_str().unwrap()]);
        assert!(out.status.success(), "round {round}: {}", String::from_utf8_lossy(&out.stderr));
        assert_eq!(std::fs::read_to_string(&marker).unwrap(), "ran:hello\n");
        std::fs::remove_file(&marker).unwrap();
    }
    assert_eq!(calls.load(Ordering::SeqCst), 1, "the second start does not call the registry");
    assert!(store.join(&digest).exists());
    let _ = std::fs::remove_dir_all(&dir);
}

fn refused_without_starting(out: &Output, reason: &str, marker: &Path) {
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains(reason), "{stderr}");
    assert!(!marker.exists(), "the job must not have started");
}

#[test]
fn a_digest_mismatch_starts_nothing() {
    let served = b"#!/bin/sh\ntouch \"$1\"\n";
    let digest = sha256_hex(b"#!/bin/sh\nsomething else\n");
    let (address, _) = registry(answer_with(served));
    let dir = scratch("mismatch");
    let marker = dir.join("marker");
    let store = dir.join("binaries");
    let out = run(&address, &digest, &store, &[marker.to_str().unwrap()]);
    refused_without_starting(&out, "differs from the declared one", &marker);
    assert!(!store.join(&digest).exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_unreachable_registry_starts_nothing() {
    let address = {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().to_string()
    };
    let dir = scratch("down");
    let marker = dir.join("marker");
    let out = run(&address, &"b".repeat(64), &dir.join("binaries"), &[marker.to_str().unwrap()]);
    refused_without_starting(&out, "cannot fetch the binary", &marker);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_file_that_cannot_run_starts_nothing() {
    let served = b"not a program, not a script\n";
    let digest = sha256_hex(served);
    let (address, _) = registry(answer_with(served));
    let dir = scratch("text");
    let marker = dir.join("marker");
    let out = run(&address, &digest, &dir.join("binaries"), &[marker.to_str().unwrap()]);
    refused_without_starting(&out, "cannot be executed", &marker);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_blob_announced_over_the_size_limit_starts_nothing() {
    let announced = b"HTTP/1.1 200 OK\r\nContent-Length: 999999999999\r\n\r\n".to_vec();
    let (address, _) = registry(announced);
    let dir = scratch("large");
    let marker = dir.join("marker");
    let out = run(&address, &"c".repeat(64), &dir.join("binaries"), &[marker.to_str().unwrap()]);
    refused_without_starting(&out, "passed its limit", &marker);
    let _ = std::fs::remove_dir_all(&dir);
}

/// The name of the n-th older version in the store (a digest-shaped name).
fn old_digest(n: u8) -> String {
    format!("{n:02x}").repeat(32)
}

fn put_old(store: &Path, n: u8, hours_older: u64) -> PathBuf {
    std::fs::create_dir_all(store).unwrap();
    let path = store.join(old_digest(n));
    std::fs::write(&path, b"\x7fELF-an-older-version").unwrap();
    let file = std::fs::File::options().write(true).open(&path).unwrap();
    file.set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(3600 * hours_older)).unwrap();
    path
}

fn sorted_names(store: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(store).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into()).collect();
    names.sort();
    names
}

#[test]
fn three_older_files_are_swept_down_to_the_started_one_and_the_one_before_it() {
    let script = b"#!/bin/sh\necho ran > \"$1\"\n";
    let digest = sha256_hex(script);
    let (address, _) = registry(answer_with(script));
    let dir = scratch("sweep");
    let (marker, store) = (dir.join("marker"), dir.join("binaries"));
    for (n, hours) in [(1, 40), (2, 30), (3, 20), (4, 10)] {
        put_old(&store, n, hours);
    }
    let out = run(&address, &digest, &store, &[marker.to_str().unwrap()]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(marker.exists(), "the job ran");
    let mut stay = vec![digest.clone(), old_digest(4)];
    stay.sort();
    assert_eq!(sorted_names(&store), stay, "the started version and the one before it are all that is left");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_older_entry_that_cannot_be_removed_is_told_and_the_job_still_starts() {
    let script = b"#!/bin/sh\necho ran > \"$1\"\n";
    let digest = sha256_hex(script);
    let (address, _) = registry(answer_with(script));
    let dir = scratch("sweep-stuck");
    let (marker, store) = (dir.join("marker"), dir.join("binaries"));
    put_old(&store, 1, 40);
    // A directory under a digest's name cannot be removed as a file: the stand-in for an entry that stays.
    std::fs::create_dir_all(store.join(old_digest(2))).unwrap();
    std::fs::File::open(store.join(old_digest(2))).unwrap().set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(3600 * 30)).unwrap();
    put_old(&store, 3, 20);
    put_old(&store, 4, 10);
    let out = run(&address, &digest, &store, &[marker.to_str().unwrap()]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(marker.exists(), "the job ran although an entry could not be removed");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("cannot remove the older binary") && stderr.contains(&old_digest(2)), "{stderr}");
    assert!(!store.join(old_digest(1)).exists() && store.join(old_digest(2)).exists(), "the other old file went, the stuck one stays");
    let _ = std::fs::remove_dir_all(&dir);
}
