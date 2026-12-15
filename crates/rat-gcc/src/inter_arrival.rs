// Copyright The WebRTC project authors. All rights reserved.
// Rust translation; BSD-3-Clause. See LICENSE-BSD-3-Clause, PATENTS and AUTHORS.
// Upstream revision: 8c5615205550ae8701066fb6eb4953cdbd3d4fc1
//! Port of goog_cc/inter_arrival_delta.{h,cc}.
#[derive(Clone, Copy, Default)]
struct Group {
    first_send: i64,
    send: i64,
    first_arrival: i64,
    complete: Option<i64>,
    system: i64,
    size: i64,
}
#[derive(Default)]
pub struct InterArrival {
    current: Group,
    previous: Group,
    reordered: u32,
}
#[derive(Debug, Clone, Copy)]
pub struct Deltas {
    pub send_us: i64,
    pub arrival_us: i64,
    pub size: i64,
}
impl InterArrival {
    pub fn compute(&mut self, send: i64, arrival: i64, system: i64, size: u64) -> Option<Deltas> {
        let mut result = None;
        if self.current.complete.is_none() {
            self.current.send = send;
            self.current.first_send = send;
            self.current.first_arrival = arrival;
        } else if send < self.current.first_send {
            return None;
        } else {
            let arrival_delta = arrival - self.current.complete.unwrap();
            let send_delta = send - self.current.send;
            let burst = send_delta == 0
                || (arrival_delta - send_delta < 0
                    && arrival_delta <= 5000
                    && arrival - self.current.first_arrival < 100_000);
            if !burst && send - self.current.first_send > 5000 {
                if let Some(previous_complete) = self.previous.complete {
                    let delta = self.current.complete.unwrap() - previous_complete;
                    if delta - (self.current.system - self.previous.system) >= 3_000_000 {
                        *self = Self::default();
                        return None;
                    }
                    if delta < 0 {
                        self.reordered += 1;
                        if self.reordered >= 3 {
                            *self = Self::default();
                        }
                        return None;
                    }
                    self.reordered = 0;
                    result = Some(Deltas {
                        send_us: self.current.send - self.previous.send,
                        arrival_us: delta,
                        size: self.current.size - self.previous.size,
                    });
                }
                self.previous = self.current;
                self.current.first_send = send;
                self.current.send = send;
                self.current.first_arrival = arrival;
                self.current.size = 0;
            } else {
                self.current.send = self.current.send.max(send);
            }
        }
        self.current.size += size as i64;
        self.current.complete = Some(arrival);
        self.current.system = system;
        result
    }
}
