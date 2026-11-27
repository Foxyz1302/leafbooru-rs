//! Non-blocking GPU timestamp measurement for the Android renderer probe.
//!
//! A two-slot timestamp query set is written around the scene pass(es) in
//! [`super::frame`], resolved into a readback ring, and mapped asynchronously.
//! The next frame harvests the previous result; no frame ever waits on the GPU
//! (`Device::poll(PollType::Poll)` is non-blocking).
//!
//! The mechanism is compiled on every target but only activated when the call
//! site asks for it (Android) *and* the device actually enabled
//! `TIMESTAMP_QUERY` + `TIMESTAMP_QUERY_INSIDE_ENCODERS`. Otherwise every
//! method is a cheap no-op and [`GpuTimings::take_latest_ns`] returns `None`.

use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};

/// Timestamps captured per frame: scene begin and scene end.
const QUERY_COUNT: u32 = 2;
/// Two little-endian `u64` ticks.
const RESULT_BYTES: u64 = QUERY_COUNT as u64 * 8;
/// Enough readbacks that a delayed map never stalls the renderer for long.
const SLOT_COUNT: usize = 4;

const STATE_FREE: u8 = 0;
const STATE_IN_USE: u8 = 1;
const STATE_PENDING: u8 = 2;
const STATE_READY: u8 = 3;
const STATE_FAILED: u8 = 4;

/// Per-renderer GPU timing state. Inactive unless `enabled` and the device
/// enabled the timestamp features.
pub(crate) struct GpuTimings {
    active: Option<Active>,
    latest_ns: Option<f64>,
}

struct Active {
    query_set: wgpu::QuerySet,
    resolve_buffer: wgpu::Buffer,
    slots: Vec<TimestampSlot>,
    next_slot: usize,
    /// Nanoseconds per timestamp tick (Vulkan `timestampPeriod` semantics).
    period_ns: f32,
}

struct TimestampSlot {
    buffer: wgpu::Buffer,
    state: Arc<AtomicU8>,
}

impl GpuTimings {
    /// Builds the query set and readback ring when both the caller and the
    /// device support timestamps. `enabled` is the platform gate.
    pub(crate) fn new(device: &wgpu::Device, queue: &wgpu::Queue, enabled: bool) -> Self {
        let features = device.features();
        let has_query = features.contains(wgpu::Features::TIMESTAMP_QUERY);
        let has_encoders = features.contains(wgpu::Features::TIMESTAMP_QUERY_INSIDE_ENCODERS);
        if !enabled || !has_query || !has_encoders {
            if enabled {
                log::info!(
                    "gpu timestamps unavailable: timestamp_query={has_query} \
                     inside_encoders={has_encoders}"
                );
            }
            return Self {
                active: None,
                latest_ns: None,
            };
        }

        let period_ns = queue.get_timestamp_period();
        if !(period_ns.is_finite() && period_ns > 0.0) {
            log::info!("gpu timestamps unavailable: invalid timestamp period {period_ns}");
            return Self {
                active: None,
                latest_ns: None,
            };
        }

        let query_set = device.create_query_set(&wgpu::QuerySetDescriptor {
            label: Some("gpu_frame_timestamps"),
            ty: wgpu::QueryType::Timestamp,
            count: QUERY_COUNT,
        });
        let resolve_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("gpu_timestamp_resolve"),
            size: RESULT_BYTES,
            usage: wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let slots = (0..SLOT_COUNT)
            .map(|_| {
                let buffer = device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("gpu_timestamp_readback"),
                    size: RESULT_BYTES,
                    usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                    mapped_at_creation: false,
                });
                TimestampSlot {
                    buffer,
                    state: Arc::new(AtomicU8::new(STATE_FREE)),
                }
            })
            .collect();

        log::info!("gpu timestamps enabled (timestamp_period={period_ns} ns/tick)");
        Self {
            active: Some(Active {
                query_set,
                resolve_buffer,
                slots,
                next_slot: 0,
                period_ns,
            }),
            latest_ns: None,
        }
    }

    /// Services completed map callbacks without blocking and returns a free
    /// readback slot for this frame, or `None` when timings are inactive.
    pub(crate) fn begin(&mut self, device: &wgpu::Device) -> Option<usize> {
        self.active.as_ref()?;

        // Collect any readback the GPU finished since the last frame. `Poll` only
        // checks for completion; it never waits.
        let _ = device.poll(wgpu::PollType::Poll);
        self.harvest();

        let active = self.active.as_mut().expect("active timing state");
        let mut picked = None;
        for _ in 0..SLOT_COUNT {
            let index = active.next_slot;
            active.next_slot = (active.next_slot + 1) % SLOT_COUNT;
            if active.slots[index].state.load(Ordering::Relaxed) == STATE_FREE {
                active.slots[index]
                    .state
                    .store(STATE_IN_USE, Ordering::Relaxed);
                picked = Some(index);
                break;
            }
        }
        picked
    }

    fn harvest(&mut self) {
        let Some(active) = self.active.as_mut() else {
            return;
        };
        let mut latest = None;
        for slot in &active.slots {
            match slot.state.load(Ordering::Relaxed) {
                STATE_READY => {
                    let mut bytes = [0u8; RESULT_BYTES as usize];
                    {
                        let view = slot.buffer.slice(..).get_mapped_range();
                        bytes.copy_from_slice(&view);
                    }
                    slot.buffer.unmap();
                    slot.state.store(STATE_FREE, Ordering::Relaxed);

                    let begin = u64::from_le_bytes(bytes[..8].try_into().expect("8 bytes"));
                    let end = u64::from_le_bytes(bytes[8..].try_into().expect("8 bytes"));
                    let ticks = end.wrapping_sub(begin);
                    let ns = ticks as f64 * f64::from(active.period_ns);
                    if ns.is_finite() && ns >= 0.0 {
                        latest = Some(ns);
                    }
                }
                STATE_FAILED => {
                    // A failed map must not be unmapped; just recycle the slot.
                    slot.state.store(STATE_FREE, Ordering::Relaxed);
                }
                _ => {}
            }
        }
        if latest.is_some() {
            self.latest_ns = latest;
        }
    }

    /// Writes the timestamp that marks the start of scene encoding.
    pub(crate) fn write_begin(&self, encoder: &mut wgpu::CommandEncoder) {
        if let Some(active) = &self.active {
            encoder.write_timestamp(&active.query_set, 0);
        }
    }

    /// Writes the timestamp that marks the end of scene encoding.
    pub(crate) fn write_end(&self, encoder: &mut wgpu::CommandEncoder) {
        if let Some(active) = &self.active {
            encoder.write_timestamp(&active.query_set, 1);
        }
    }

    /// Resolves the two timestamps and copies them into the frame's readback slot.
    pub(crate) fn resolve(&self, encoder: &mut wgpu::CommandEncoder, slot: usize) {
        if let Some(active) = &self.active {
            encoder.resolve_query_set(&active.query_set, 0..QUERY_COUNT, &active.resolve_buffer, 0);
            encoder.copy_buffer_to_buffer(
                &active.resolve_buffer,
                0,
                &active.slots[slot].buffer,
                0,
                RESULT_BYTES,
            );
        }
    }

    /// Starts the asynchronous map for a submitted frame. The callback only
    /// flips an atomic; the result is read on a later [`Self::begin`].
    pub(crate) fn arm(&mut self, slot: usize) {
        let Some(active) = self.active.as_mut() else {
            return;
        };
        let entry = &mut active.slots[slot];
        if entry.state.load(Ordering::Relaxed) != STATE_IN_USE {
            return;
        }
        let state = Arc::clone(&entry.state);
        state.store(STATE_PENDING, Ordering::Relaxed);
        entry
            .buffer
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |result| {
                state.store(
                    if result.is_ok() {
                        STATE_READY
                    } else {
                        STATE_FAILED
                    },
                    Ordering::Relaxed,
                );
            });
    }

    /// Releases a slot whose frame was never submitted.
    pub(crate) fn cancel(&mut self, slot: usize) {
        let Some(active) = self.active.as_mut() else {
            return;
        };
        let entry = &mut active.slots[slot];
        if entry.state.load(Ordering::Relaxed) == STATE_IN_USE {
            entry.state.store(STATE_FREE, Ordering::Relaxed);
        }
    }

    /// Takes the most recently harvested scene GPU duration, in nanoseconds.
    /// Only the Android draw-phase logger consumes it.
    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    pub(crate) fn take_latest_ns(&mut self) -> Option<f64> {
        self.latest_ns.take()
    }
}
