//! The link between plugin and app, without Windows.

use atomic_voice_apo::block::{mode, Block, RING};
use atomic_voice_apo::link::{AppEnd, PluginEnd};
use std::f32::consts::TAU;

const N: usize = 480;

fn tone(at: usize, n: usize) -> Vec<f32> {
    // Whole turns are left out: a long run would make the numbers too large to be exact.
    (at..at + n).map(|i| 0.5 * (TAU * 220.0 * (i % 48_000) as f32 / 48_000.0).sin()).collect()
}

/// Runs the plugin for `blocks` calls on a tone. `app(k)` tells whether the app works in time
/// during call `k`; it flips the sign of the voice, so it can be told from the plain mic.
struct Rig {
    block: Box<Block>,
    plugin: PluginEnd,
    app: AppEnd,
    k: usize,
    out: Vec<f32>,
}

impl Rig {
    fn new() -> Rig {
        let block = Block::boxed();
        let plugin = PluginEnd::new(&block, 48_000, N).unwrap();
        Rig { block, plugin, app: AppEnd::default(), k: 0, out: vec![] }
    }

    fn call(&mut self) {
        let mut b = tone(self.k * N, N);
        self.plugin.process(&self.block, &mut b);
        self.out.extend(b);
        self.k += 1;
    }

    fn app_works(&mut self, m: u32) {
        self.app.poll(&self.block, m);
        let mut x = [0f32; N];
        while self.app.read(&self.block, &mut x) {
            x.iter_mut().for_each(|v| *v = -*v);
            self.app.write(&self.block, &x);
        }
    }

    fn run(&mut self, calls: usize, m: Option<u32>) {
        for _ in 0..calls {
            self.call();
            if let Some(m) = m {
                self.app_works(m);
            }
        }
    }

    fn wait(&self) -> usize {
        self.block.wait.load(std::sync::atomic::Ordering::Relaxed) as usize
    }

    /// Largest jump between neighbouring samples; the tone itself makes 0.0144.
    fn jump(&self) -> f32 {
        self.out.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max)
    }
}

fn same(a: &[f32], b: &[f32]) {
    assert_eq!(a.len(), b.len());
    for (i, (x, y)) in a.iter().zip(b).enumerate() {
        assert!((x - y).abs() < 1e-5, "sample {i}: {x} is not {y}");
    }
}

#[test]
fn without_the_app_the_mic_is_untouched() {
    let mut r = Rig::new();
    r.run(200, None);
    assert_eq!(r.out, tone(0, 200 * N));
}

#[test]
fn the_voice_arrives_exactly_one_block_later() {
    let mut r = Rig::new();
    r.run(50, Some(mode::ON));
    let flipped: Vec<f32> = tone(39 * N, 10 * N).iter().map(|v| -v).collect();
    same(&r.out[40 * N..], &flipped);
    assert_eq!(r.wait(), N);
}

#[test]
fn a_late_answer_is_covered_by_the_mic_of_the_same_moment() {
    let mut r = Rig::new();
    r.run(50, Some(mode::ON));
    // The app misses one call and catches up after the next.
    r.run(1, None);
    let from = r.out.len();
    r.call();
    same(&r.out[from + 240..], &tone(from + 240 - N, 240));
    r.app_works(mode::ON);
    r.run(20, Some(mode::ON));
    assert_eq!(r.wait(), 2 * N, "one late answer adds one block of waiting");
    let flipped: Vec<f32> = tone(r.out.len() - 7 * N, 5 * N).iter().map(|v| -v).collect();
    same(&r.out[r.out.len() - 5 * N..], &flipped);
}

#[test]
fn nothing_clicks_when_the_app_comes_stalls_and_goes() {
    let mut r = Rig::new();
    r.run(20, None);
    r.run(60, Some(mode::ON));
    r.run(3, None);
    r.run(60, Some(mode::ON));
    r.run(100, None);
    r.run(30, Some(mode::ON));
    r.run(30, Some(mode::MUTED));
    r.run(30, Some(mode::OFF));
    // A 5 ms blend between a tone and its mirror image adds a little to the tone's own slope.
    assert!(r.jump() < 0.025, "jump of {}", r.jump());
}

#[test]
fn when_the_app_dies_the_plain_mic_comes_back_without_delay() {
    let mut r = Rig::new();
    r.run(50, Some(mode::ON));
    r.run(80, None);
    let n = r.out.len();
    same(&r.out[n - 10 * N..], &tone(n - 10 * N, 10 * N));
}

#[test]
fn a_crash_while_muted_keeps_the_mic_closed() {
    let mut r = Rig::new();
    r.run(50, Some(mode::MUTED));
    r.run(500, None);
    assert!(r.out[r.out.len() - 400 * N..].iter().all(|v| *v == 0.0));
    // Also for the next program that opens the mic.
    let mut again = PluginEnd::new(&r.block, 48_000, N).unwrap();
    let mut b = tone(0, N);
    again.process(&r.block, &mut b);
    assert!(b.iter().all(|v| *v == 0.0));
}

#[test]
fn waiting_time_is_taken_back_without_a_click() {
    let mut r = Rig::new();
    r.run(50, Some(mode::ON));
    r.run(2, None);
    r.run(20, Some(mode::ON));
    let late = r.wait();
    assert!(late > N);
    r.run(3 * 6100, Some(mode::ON));
    assert_eq!(r.wait(), N);
    assert!(r.jump() < 0.03, "jump of {}", r.jump());
}

#[test]
fn a_hopelessly_slow_app_never_adds_more_than_40_ms() {
    let mut r = Rig::new();
    for k in 0..3000 {
        r.call();
        if k % 7 == 0 {
            r.app_works(mode::ON);
        }
    }
    assert!(r.wait() <= 4 * N);
}

#[test]
fn an_app_that_overslept_never_sends_old_sound() {
    let mut r = Rig::new();
    r.run(50, Some(mode::ON));
    // Longer than the ring, but shorter than the time after which it counts as gone.
    r.run(40, None);
    r.run(20, Some(mode::ON));
    let w = r.wait();
    let from = r.out.len() - 5 * N;
    let want: Vec<f32> = tone(from - w, 5 * N).iter().map(|v| -v).collect();
    same(&r.out[from..], &want);
    assert!(r.jump() < 0.03, "jump of {}", r.jump());
}

#[test]
fn a_new_stream_is_joined_and_the_old_one_forgotten() {
    let mut r = Rig::new();
    r.run(50, Some(mode::ON));
    let old = std::mem::replace(&mut r.plugin, PluginEnd::new(&r.block, 48_000, N).unwrap());
    old.end(&r.block);
    r.k = 0;
    r.out.clear();
    r.run(30, Some(mode::ON));
    let flipped: Vec<f32> = tone(19 * N, 10 * N).iter().map(|v| -v).collect();
    same(&r.out[20 * N..], &flipped);
}

#[test]
fn any_block_size_keeps_the_sound_in_order() {
    let block = Block::boxed();
    let mut plugin = PluginEnd::new(&block, 48_000, N).unwrap();
    let mut app = AppEnd::default();
    let (mut at, mut out, mut x) = (0, vec![], [0f32; 48]);
    for k in 0..2000 {
        let n = [480, 48, 441, 7 * 48, 1, 160][k % 6];
        let mut b = tone(at, n);
        plugin.process(&block, &mut b);
        out.extend(b);
        at += n;
        app.poll(&block, mode::ON);
        while app.read(&block, &mut x) {
            app.write(&block, &x);
        }
    }
    let n = 100_000;
    let wait = block.wait.load(std::sync::atomic::Ordering::Relaxed) as usize;
    same(&out[at - n..], &tone(at - n - wait, n));
}

#[test]
fn garbage_from_another_program_is_harmless() {
    use std::sync::atomic::Ordering::Relaxed;
    let mut r = Rig::new();
    let mut seed = 1u64;
    let mut rnd = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    for _ in 0..20_000 {
        let b = &r.block;
        b.app_beat.store(rnd() as u32, Relaxed);
        b.app_delay.store(rnd() as u32, Relaxed);
        b.mode.store(rnd() as u32 % 4, Relaxed);
        b.app_stream.store(b.stream.load(Relaxed), Relaxed);
        b.wait.store(rnd() as u32, Relaxed);
        let near = r.k as u64 * N as u64;
        for lane in [&b.voice, &b.mic] {
            lane.begin.store([0, rnd(), near][rnd() as usize % 3], Relaxed);
            lane.end.store([rnd(), near, near + N as u64, u64::MAX, 0][rnd() as usize % 5], Relaxed);
            lane.data[rnd() as usize % RING].store(rnd() as u32, Relaxed);
        }
        r.call();
        let mut x = [0f32; N];
        r.app.poll(&r.block, mode::ON);
        if r.app.read(&r.block, &mut x) {
            r.app.write(&r.block, &x);
        }
    }
    assert!(r.out.iter().all(|v| v.is_finite() && v.abs() <= 16.0));
}

#[test]
fn formats_the_link_does_not_carry_are_refused() {
    let b = Block::boxed();
    assert!(PluginEnd::new(&b, 48_000, 0).is_none());
    assert!(PluginEnd::new(&b, 0, N).is_none());
    assert!(PluginEnd::new(&b, 48_000, 100_000).is_none());
    b.version.store(99, std::sync::atomic::Ordering::Relaxed);
    assert!(PluginEnd::new(&b, 48_000, N).is_none());
}

#[test]
fn stereo_is_untouched_without_the_app_and_carries_the_voice_with_it() {
    use std::sync::atomic::Ordering::Relaxed;
    let block = Block::boxed();
    block.channel.store(1, Relaxed);
    let mut plugin = PluginEnd::new(&block, 48_000, N).unwrap();
    let mut app = AppEnd::default();
    // The voice is on the first channel only, like a mic on a two-input interface.
    let mic = |k: usize| -> Vec<f32> { tone(k * N, N).iter().flat_map(|&v| [v, 0.25]).collect() };
    let mut x = [0f32; N];
    let mut all = vec![];
    for k in 0..200 {
        let mut b = mic(k);
        plugin.process_frames(&block, &mut b, 2);
        if k < 20 || k >= 150 {
            assert_eq!(b, mic(k), "call {k}");
        }
        if (40..60).contains(&k) {
            for (f, want) in b.chunks(2).zip(tone((k - 1) * N, N)) {
                assert!((f[0] + want).abs() < 1e-5 && f[0] == f[1]);
            }
        }
        all.extend(b);
        if (20..60).contains(&k) {
            app.poll(&block, mode::ON);
            while app.read(&block, &mut x) {
                x.iter_mut().for_each(|v| *v = -*v);
                app.write(&block, &x);
            }
        }
    }
    let jump = all.chunks(2).zip(all.chunks(2).skip(1)).map(|(a, b)| (a[1] - b[1]).abs()).fold(0.0, f32::max);
    assert!(jump < 0.03, "jump of {jump}");
}

/// Windows calls every 128 samples (low-latency mode), the app works on 480 at a time.
#[test]
fn small_calls_get_the_whole_piece_of_the_app_without_late_answers() {
    use std::sync::atomic::Ordering::Relaxed;
    for period in [128usize, 160, 441, 256, 480, 960] {
        let block = Block::boxed();
        let mut app = AppEnd::default();
        app.set_delay(&block, 0, 100);
        let mut plugin = PluginEnd::new(&block, 48_000, period).unwrap();
        let (mut out, mut x) = (vec![], [0f32; 480]);
        for k in 0..3000 {
            let mut b = tone(k * period, period);
            plugin.process(&block, &mut b);
            out.extend(b);
            app.poll(&block, mode::ON);
            while app.read(&block, &mut x) {
                x.iter_mut().for_each(|v| *v = -*v);
                app.write(&block, &x);
            }
        }
        let wait = block.wait.load(Relaxed) as usize;
        assert!(wait <= 480 + 2 * period, "period {period} waits {wait}");
        assert!(block.late.load(Relaxed) as usize <= period, "period {period}: {} late", block.late.load(Relaxed));
        let n = 100 * period;
        let at = out.len() - n;
        let want: Vec<f32> = tone(at - wait, n).iter().map(|v| -v).collect();
        same(&out[at..], &want);
    }
}

/// Answers may come from another thread, some pieces later than the reading.
#[test]
fn answers_that_trail_the_reading_land_where_they_belong() {
    use atomic_voice_apo::link::Answer;
    let mut r = Rig::new();
    let mut answer = Answer::default();
    let mut held = std::collections::VecDeque::new();
    for _ in 0..400 {
        r.call();
        r.app.poll(&r.block, mode::ON);
        let mut x = [0f32; N];
        while r.app.read(&r.block, &mut x) {
            held.push_back((r.app.place(N), x.map(|v| -v)));
        }
        while held.len() > 1 {
            let (place, v) = held.pop_front().unwrap();
            answer.write(&r.block, place, &v);
        }
    }
    let wait = r.wait();
    assert_eq!(wait, 2 * N);
    let flipped: Vec<f32> = tone(300 * N - wait, 100 * N).iter().map(|v| -v).collect();
    same(&r.out[300 * N..], &flipped);
}

/// The app's first answer is often slow. That alone must not cost 10 ms for the next minute.
#[test]
fn one_slow_first_answer_does_not_add_waiting() {
    let mut r = Rig::new();
    r.call();
    r.app.poll(&r.block, mode::ON);
    let mut x = [0f32; N];
    assert!(r.app.read(&r.block, &mut x));
    r.call(); // This call came before the first answer was ready.
    r.app.write(&r.block, &x);
    r.call(); // The second answer is late.
    r.run(50, Some(mode::ON));
    assert_eq!(r.wait(), N);
}

/// Calls until the extra waiting is taken back, `None` if it still stands after ten minutes.
fn calls_until_calm(r: &mut Rig, slow_one: impl Fn(usize) -> bool) -> Option<usize> {
    for k in 0..60_000 {
        // A slow answer comes after the next call: too late for 10 ms of waiting, fine for 20.
        if slow_one(k) {
            r.call();
        }
        r.run(1, Some(mode::ON));
        if r.wait() == N {
            return Some(k);
        }
    }
    None
}

#[test]
fn one_hiccup_costs_delay_for_half_a_minute_but_repeated_ones_for_longer() {
    let mut r = Rig::new();
    let seconds: Vec<_> = (0..3)
        .map(|_| {
            r.run(100, Some(mode::ON));
            r.run(1, None);
            r.run(5, Some(mode::ON));
            assert_eq!(r.wait(), 2 * N);
            (calls_until_calm(&mut r, |_| false).unwrap() + 50) / 100
        })
        .collect();
    assert_eq!(seconds, [30, 60, 120]);
    assert!(r.jump() < 0.03, "jump of {}", r.jump());
}

#[test]
fn a_pc_that_is_slow_now_and_then_is_heard_once_not_every_time() {
    let mut r = Rig::new();
    r.run(100, Some(mode::ON));
    r.run(1, None);
    r.run(5, Some(mode::ON));
    let late = |r: &Rig| r.block.late.load(std::sync::atomic::Ordering::Relaxed);
    let before = late(&r);
    // Slow once every 25 seconds: the waiting stays, and nothing is late any more.
    assert_eq!(calls_until_calm(&mut r, |k| k % 2500 == 2499), None);
    assert_eq!(r.wait(), 2 * N);
    assert_eq!(late(&r), before);
}

#[test]
fn a_new_stream_starts_with_the_waiting_the_last_one_needed() {
    let mut r = Rig::new();
    r.run(100, Some(mode::ON));
    r.run(1, None);
    r.run(5, Some(mode::ON));
    r.plugin = PluginEnd::new(&r.block, 48_000, N).unwrap();
    assert_eq!(r.wait(), 2 * N);
    // Another format starts afresh, and nonsense in the memory never makes it wait for long.
    r.plugin = PluginEnd::new(&r.block, 44_100, 441).unwrap();
    assert_eq!(r.wait(), 441);
    r.block.wait.store(u32::MAX, std::sync::atomic::Ordering::Relaxed);
    r.plugin = PluginEnd::new(&r.block, 44_100, 441).unwrap();
    assert_eq!(r.wait(), 4 * 441);
}
