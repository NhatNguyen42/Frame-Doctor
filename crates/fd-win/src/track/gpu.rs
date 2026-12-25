//! Works out when each program kept the graphics card busy.
//!
//! Windows reports every packet of work that enters and leaves each of the card's queues. A
//! program is "busy" while at least one of its packets is at the front of a queue. The method
//! follows PresentMon's GpuTrace (MIT licence, see THIRD_PARTY.md).

use std::collections::VecDeque;

use crate::util::{FastMap, trim_front};

/// Work that limits the frame rate, or side work such as copying and video.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Engine {
    #[default]
    Render,
    Side,
}

#[derive(Clone, Copy, Debug)]
pub struct GpuSlice {
    pub start: i64,
    pub end: i64,
    pub pid: u32,
    pub adapter: u8,
    pub engine: Engine,
}

#[derive(Default, Clone, Copy)]
struct Busy {
    running: u32,
    since: i64,
    first: i64,
    last: i64,
    acc: i64,
}

#[derive(Default)]
struct Proc {
    render: Busy,
    side: Busy,
    /// All render work since the start, to tell which card a program really uses.
    total: i64,
}

impl Proc {
    fn get(&mut self, e: Engine) -> &mut Busy {
        match e {
            Engine::Render => &mut self.render,
            Engine::Side => &mut self.side,
        }
    }
}

struct Packet {
    /// None for packets that only wait for something; they block the queue but do no work.
    pid: Option<u32>,
    seq: u32,
    done: bool,
}

struct Context {
    pid: Option<u32>,
    node: usize,
    parent: u64,
    is_parent: bool,
    hw_queue: bool,
}

#[derive(Default)]
struct Node {
    adapter: u8,
    engine: Engine,
    queue: VecDeque<Packet>,
}

/// GPU part of one finished frame.
#[derive(Clone, Copy, Default, Debug)]
pub struct FrameGpu {
    pub start: i64,
    pub ready: i64,
    pub busy: i64,
}

#[derive(Default)]
pub struct GpuTracker {
    adapters: Vec<u64>,
    devices: FastMap<u64, u64>,
    nodes: FastMap<(u64, u32), usize>,
    contexts: FastMap<u64, Context>,
    store: Vec<Node>,
    procs: FastMap<(u32, u8), Proc>,
    /// Finished stretches of work, oldest first.
    pub slices: VecDeque<GpuSlice>,
    /// How far back `slices` reaches, in clock ticks. 0 keeps nothing.
    pub keep: i64,
}

impl GpuTracker {
    fn node(&mut self, adapter: u64, ordinal: u32) -> usize {
        let index = self.adapters.iter().position(|a| *a == adapter).unwrap_or_else(|| {
            self.adapters.push(adapter);
            self.adapters.len() - 1
        });
        let store = &mut self.store;
        *self.nodes.entry((adapter, ordinal)).or_insert_with(|| {
            store.push(Node { adapter: index.min(255) as u8, ..Default::default() });
            store.len() - 1
        })
    }

    pub fn device(&mut self, device: u64, adapter: u64) {
        self.devices.insert(device, adapter);
    }

    pub fn device_gone(&mut self, device: u64) {
        self.devices.remove(&device);
    }

    pub fn engine_type(&mut self, adapter: u64, ordinal: u32, kind: u32) {
        // 0 other (compute queues), 1 3D, 2-4 video, 5 scene assembly, 6 copy, 7 overlay, 8 crypto
        let n = self.node(adapter, ordinal);
        self.store[n].engine = if kind <= 1 { Engine::Render } else { Engine::Side };
    }

    pub fn context(&mut self, ctx: u64, device: u64, ordinal: u32, pid: u32) {
        let Some(&adapter) = self.devices.get(&device) else { return };
        let node = self.node(adapter, ordinal);
        self.contexts.insert(ctx, Context { pid: (pid != 0).then_some(pid), node, parent: 0, is_parent: false, hw_queue: false });
    }

    pub fn context_gone(&mut self, ctx: u64) {
        if let Some(c) = self.contexts.remove(&ctx)
            && c.is_parent
        {
            self.contexts.retain(|_, c| c.parent != ctx);
        }
    }

    pub fn hw_queue(&mut self, ctx: u64, queue: u64) {
        let Some(parent) = self.contexts.get_mut(&ctx) else { return };
        parent.is_parent = true;
        let (pid, node) = (parent.pid, parent.node);
        // Every hardware queue runs on its own, so it gets a queue of its own here too.
        self.store.push(Node { adapter: self.store[node].adapter, engine: self.store[node].engine, queue: VecDeque::new() });
        self.contexts.insert(queue, Context { pid, node: self.store.len() - 1, parent: ctx, is_parent: false, hw_queue: true });
    }

    pub fn queue_packet_start(&mut self, ctx: u64, seq: u32, pid: u32, t: i64, wait: bool) {
        let Some(c) = self.contexts.get_mut(&ctx) else { return };
        if c.pid.is_none() {
            c.pid = Some(pid);
        }
        if c.hw_queue {
            self.enqueue(ctx, seq, t, wait);
        }
    }

    pub fn queue_packet_stop(&mut self, ctx: u64, seq: u32, t: i64) {
        if self.contexts.get(&ctx).is_some_and(|c| c.hw_queue) {
            self.complete(ctx, seq, t);
        }
    }

    pub fn dma_start(&mut self, ctx: u64, seq: u32, t: i64) {
        self.enqueue(ctx, seq, t, false);
    }

    pub fn dma_done(&mut self, ctx: u64, seq: u32, t: i64) {
        self.complete(ctx, seq, t);
    }

    fn enqueue(&mut self, ctx: u64, seq: u32, t: i64, wait: bool) {
        let Some((pid, at)) = self.contexts.get(&ctx).and_then(|c| Some((c.pid?, c.node))) else { return };
        let node = &mut self.store[at];
        // A queue this long means we lost the matching "done" events; start over.
        if node.queue.len() > 4096 {
            let (adapter, engine) = (node.adapter, node.engine);
            let front = node.queue.front().and_then(|p| p.pid);
            node.queue.clear();
            if let Some(p) = front {
                self.stop(p, adapter, engine, t);
            }
        }
        let node = &mut self.store[at];
        let (adapter, engine) = (node.adapter, node.engine);
        node.queue.push_back(Packet { pid: (!wait).then_some(pid), seq, done: false });
        if !wait && node.queue.len() == 1 {
            self.start(pid, adapter, engine, t);
        }
    }

    fn complete(&mut self, ctx: u64, seq: u32, t: i64) {
        let Some(at_node) = self.contexts.get(&ctx).filter(|c| c.pid.is_some()).map(|c| c.node) else { return };
        let node = &mut self.store[at_node];
        let (adapter, engine) = (node.adapter, node.engine);
        let Some(front) = node.queue.front() else { return };
        let running = front.pid;
        if seq < front.seq {
            return;
        }
        if seq > front.seq {
            let Some(at) = node.queue.iter().position(|p| p.seq == seq) else { return };
            if node.queue[at].pid.is_none() {
                // A wait that is over before it reached the front.
                node.queue[at].done = true;
                return;
            }
            // We missed the end of the packets before this one. Drop them, and let the packet
            // that was running end now.
            node.queue.drain(..at);
            node.queue[0].pid = running;
        }
        if let Some(pid) = node.queue[0].pid {
            self.stop(pid, adapter, engine, t);
        }
        let node = &mut self.store[at_node];
        node.queue.pop_front();
        while let Some(n) = node.queue.front() {
            if let Some(pid) = n.pid {
                self.start(pid, adapter, engine, t);
                break;
            }
            if !n.done {
                break;
            }
            node.queue.pop_front();
        }
    }

    fn start(&mut self, pid: u32, adapter: u8, engine: Engine, t: i64) {
        let b = self.procs.entry((pid, adapter)).or_default().get(engine);
        b.running += 1;
        if b.running == 1 {
            b.since = t;
            if b.first == 0 {
                b.first = t;
            }
        }
    }

    fn stop(&mut self, pid: u32, adapter: u8, engine: Engine, t: i64) {
        let p = self.procs.entry((pid, adapter)).or_default();
        let b = p.get(engine);
        if b.running == 0 {
            return;
        }
        b.running -= 1;
        if b.running == 0 {
            let start = b.since;
            b.last = t;
            b.acc += t - start;
            b.since = 0;
            if engine == Engine::Render {
                p.total += t - start;
            }
            self.push(GpuSlice { start, end: t, pid, adapter, engine });
        }
    }

    fn push(&mut self, s: GpuSlice) {
        if self.keep > 0 && s.end > s.start {
            trim_front(&mut self.slices, |o| o.end < s.end - self.keep);
            self.slices.push_back(s);
        }
    }

    /// Closes the books on one frame of `pid`. Work still running is split at `t`.
    pub fn frame_done(&mut self, pid: u32, t: i64) -> FrameGpu {
        let mut best = FrameGpu::default();
        for adapter in 0..self.adapters.len() as u8 {
            let Some(p) = self.procs.get_mut(&(pid, adapter)) else { continue };
            let mut out = FrameGpu::default();
            let mut cut = None;
            let b = &mut p.render;
            if b.first != 0 {
                out = FrameGpu { start: b.first, ready: b.last, busy: b.acc };
                b.first = 0;
                b.last = 0;
                b.acc = 0;
            }
            if b.running > 0 {
                out.ready = t;
                if t > b.since {
                    out.busy += t - b.since;
                    p.total += t - b.since;
                    cut = Some(GpuSlice { start: b.since, end: t, pid, adapter, engine: Engine::Render });
                    b.first = t;
                    b.since = t;
                }
            }
            if let Some(c) = cut {
                self.push(c);
            }
            // A second card may only copy the finished picture to the screen. The busier one counts.
            if out.busy > best.busy || best.ready == 0 {
                best = out;
            }
        }
        best
    }

    /// The card that does most of a program's rendering, as an index into our own list.
    pub fn main_adapter(&self, pid: u32) -> Option<u8> {
        (0..self.adapters.len() as u8)
            .filter_map(|a| self.procs.get(&(pid, a)).map(|p| (p.total, a)))
            .filter(|x| x.0 > 0)
            .max()
            .map(|x| x.1)
    }

    /// Work of every program in the window, including what is still running at `hi`.
    pub fn window(&self, lo: i64, hi: i64) -> impl Iterator<Item = GpuSlice> + '_ {
        let open = self.procs.iter().flat_map(move |(&(pid, adapter), p)| {
            [(p.render, Engine::Render), (p.side, Engine::Side)]
                .into_iter()
                .filter(move |(b, _)| b.running > 0 && b.since < hi)
                .map(move |(b, engine)| GpuSlice { start: b.since, end: hi, pid, adapter, engine })
        });
        // Slices are pushed in order of their end, so everything older than `lo` is at the front.
        self.slices.iter().rev().take_while(move |s| s.end > lo).filter(move |s| s.start < hi).copied().chain(open)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tracker() -> GpuTracker {
        let mut g = GpuTracker { keep: 1_000_000, ..Default::default() };
        g.device(1, 100);
        g.engine_type(100, 0, 1);
        g.engine_type(100, 1, 6);
        g.context(10, 1, 0, 7);
        g.context(11, 1, 1, 7);
        g.context(12, 1, 0, 8);
        g
    }

    #[test]
    fn packets_run_one_after_another() {
        let mut g = tracker();
        g.dma_start(10, 1, 100);
        g.dma_start(10, 2, 110); // waits behind the first
        g.dma_done(10, 1, 150);
        g.dma_done(10, 2, 180);
        let f = g.frame_done(7, 200);
        assert_eq!((f.start, f.ready, f.busy), (100, 180, 80));
        assert_eq!(g.frame_done(7, 210).busy, 0);
    }

    #[test]
    fn other_program_in_front_is_not_ours() {
        let mut g = tracker();
        g.dma_start(12, 1, 100); // program 8 uses the engine first
        g.dma_start(10, 5, 120); // ours has to wait
        g.dma_done(12, 1, 160);
        g.dma_done(10, 5, 190);
        assert_eq!(g.frame_done(7, 200).busy, 30);
        assert_eq!(g.frame_done(8, 200).busy, 60);
        let w: Vec<_> = g.window(150, 170).map(|s| (s.pid, s.start.max(150), s.end.min(170))).collect();
        assert!(w.contains(&(8, 150, 160)) && w.contains(&(7, 160, 170)));
    }

    #[test]
    fn copy_engine_does_not_count_as_rendering() {
        let mut g = tracker();
        g.dma_start(11, 1, 100);
        g.dma_done(11, 1, 200);
        assert_eq!(g.frame_done(7, 300).busy, 0);
    }

    #[test]
    fn hardware_queues_and_waits() {
        let mut g = tracker();
        g.hw_queue(10, 50);
        g.queue_packet_start(50, 1, 7, 100, false);
        g.queue_packet_start(50, 2, 7, 105, true); // waits for a fence
        g.queue_packet_start(50, 3, 7, 110, false);
        g.queue_packet_stop(50, 1, 130);
        g.queue_packet_stop(50, 2, 170); // idle from 130 to 170
        g.queue_packet_stop(50, 3, 190);
        assert_eq!(g.frame_done(7, 200).busy, 50);
    }

    #[test]
    fn running_work_is_split_between_frames() {
        let mut g = tracker();
        g.dma_start(10, 1, 100);
        assert_eq!(g.frame_done(7, 160).busy, 60);
        g.dma_done(10, 1, 200);
        assert_eq!(g.frame_done(7, 210).busy, 40);
        assert_eq!(g.window(0, 1000).map(|s| s.end - s.start).sum::<i64>(), 100);
    }

    #[test]
    fn two_cards_are_kept_apart() {
        let mut g = tracker();
        g.device(2, 200);
        g.engine_type(200, 0, 1);
        g.context(20, 2, 0, 7);
        g.dma_start(20, 1, 100); // the second card copies the picture for 10
        g.dma_done(20, 1, 110);
        g.dma_start(10, 1, 100); // the first card renders for 70
        g.dma_done(10, 1, 170);
        assert_eq!(g.frame_done(7, 200).busy, 70);
        assert_eq!(g.main_adapter(7), Some(0));
        assert_eq!(g.main_adapter(9), None);
    }

    #[test]
    fn lost_events_do_not_block_the_queue() {
        let mut g = tracker();
        g.dma_start(10, 1, 100);
        g.dma_start(10, 2, 110);
        g.dma_start(10, 3, 120);
        g.dma_done(10, 2, 150); // the end of packet 1 never arrived
        g.dma_done(10, 3, 170);
        assert_eq!(g.frame_done(7, 200).busy, 70);
    }
}
