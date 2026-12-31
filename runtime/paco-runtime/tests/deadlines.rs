use std::io::Write;
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::time::{Duration, Instant};

use paco_runtime::{Runtime, Signal, Wake, spawn};

const LONG: Duration = Duration::from_secs(60);
const SHORT: Duration = Duration::from_millis(20);

fn pair() -> (TcpStream, TcpStream) {
    let connect = || {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let near = TcpStream::connect(listener.local_addr()?)?;
        near.set_nonblocking(true)?;
        std::io::Result::Ok((near, listener.accept()?.0))
    };
    connect().expect("a loopback connection")
}

#[test]
fn a_wait_ends_with_the_first_of_readiness_deadline_and_signal() {
    let runtime = Arc::new(Runtime::new(2));
    let start = Instant::now();

    let wait = |deadline: Duration, act: fn(&TcpStream, &Signal)| {
        let (near, mut far) = pair();
        let stop = Arc::new(Signal::new());
        let (runtime_for_task, stop_for_task) = (runtime.clone(), stop.clone());
        let handle = spawn(&runtime, move || {
            runtime_for_task.wait_readable_until(&near, Some(Instant::now() + deadline), Some(&stop_for_task)).unwrap()
        });
        act(&far, &stop);
        let wake = handle.join().unwrap();
        let _ = far.flush();
        wake
    };

    assert_eq!(wait(SHORT, |_, _| {}), Wake::TimedOut);
    assert_eq!(wait(LONG, |mut far, _| far.write_all(b"x").unwrap()), Wake::Ready);
    assert_eq!(wait(LONG, |_, stop| stop.fire()), Wake::Stopped);
    assert!(start.elapsed() < LONG, "{:?}", start.elapsed());
}

#[test]
fn a_signal_that_fired_before_the_wait_ends_it_at_once() {
    let runtime = Runtime::new(1);
    let (near, _far) = pair();
    let stop = Signal::new();
    stop.fire();

    assert_eq!(runtime.wait_readable_until(&near, None, Some(&stop)).unwrap(), Wake::Stopped);
    assert_eq!(runtime.wait_signal(&stop, None), Wake::Ready);
}

#[test]
fn a_cancelled_deadline_does_not_shorten_a_later_sleep() {
    let runtime = Runtime::new(1);
    let (near, mut far) = pair();
    far.write_all(b"x").unwrap();
    let start = Instant::now();

    // On this thread, not in a task: a thread can be unparked for a wait it
    // has already left.
    for _ in 0..200 {
        let deadline = Instant::now() + Duration::from_micros(200);
        runtime.wait_readable_until(&near, Some(deadline), None).unwrap();
        let slept = Instant::now();
        runtime.sleep_until(slept + Duration::from_millis(1));
        assert!(slept.elapsed() >= Duration::from_millis(1));
    }
    assert!(start.elapsed() < LONG);
}

#[test]
fn a_signal_wait_times_out() {
    let runtime = Runtime::new(1);

    assert_eq!(runtime.wait_signal(&Signal::new(), Some(Instant::now() + SHORT)), Wake::TimedOut);
}

/// macOS refuses a poll that long, and the poller then reported nothing.
#[test]
fn a_deadline_centuries_away_does_not_stop_events() {
    let runtime = Runtime::new(1);
    let (near, mut far) = pair();
    let writer = std::thread::spawn(move || {
        std::thread::sleep(SHORT);
        far.write_all(b"x").map(|()| far)
    });

    let deadline = Instant::now() + Duration::from_secs(200 * 365 * 86_400);
    assert_eq!(runtime.wait_readable_until(&near, Some(deadline), None).unwrap(), Wake::Ready);
    writer.join().unwrap().unwrap();
}
