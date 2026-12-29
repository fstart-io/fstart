//! Memory-mapped firmware image decode windows and provider trait.

use super::ServiceError;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FirmwareWindow {
    pub flash_offset: u64,
    pub cpu_base: u64,
    pub size: u64,
}

impl FirmwareWindow {
    pub const EMPTY: Self = Self {
        flash_offset: 0,
        cpu_base: 0,
        size: 0,
    };

    pub const fn new(flash_offset: u64, cpu_base: u64, size: u64) -> Self {
        Self {
            flash_offset,
            cpu_base,
            size,
        }
    }

    pub const fn flash_end(self) -> Option<u64> {
        self.flash_offset.checked_add(self.size)
    }

    pub const fn cpu_end(self) -> Option<u64> {
        self.cpu_base.checked_add(self.size)
    }

    pub fn contains(self, offset: u64) -> bool {
        self.flash_end()
            .is_some_and(|end| offset >= self.flash_offset && offset < end)
    }
}

/// Six covers AMD paged ROM3 (ROM2 + four 16 MiB pages on 64 MiB flash) with spare.
pub const MAX_FIRMWARE_WINDOWS: usize = 6;

/// Active windows are `windows[..window_count]`. Translation checks in order
/// and returns the first match (so preferred apertures like ROM2 come first).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FirmwareImage {
    pub size: u64,
    pub windows: [FirmwareWindow; MAX_FIRMWARE_WINDOWS],
    pub window_count: u8,
}

impl FirmwareImage {
    pub const EMPTY: Self = Self {
        size: 0,
        windows: [FirmwareWindow::EMPTY; MAX_FIRMWARE_WINDOWS],
        window_count: 0,
    };

    pub const fn single_window(base: u64, size: u64) -> Self {
        let mut windows = [FirmwareWindow::EMPTY; MAX_FIRMWARE_WINDOWS];
        windows[0] = FirmwareWindow::new(0, base, size);
        Self {
            size,
            windows,
            window_count: 1,
        }
    }

    pub const fn x86_top_of_4g(size: u64) -> Self {
        Self::single_window(0x1_0000_0000u64 - size, size)
    }

    pub fn active_windows(&self) -> &[FirmwareWindow] {
        let count = (self.window_count as usize).min(self.windows.len());
        &self.windows[..count]
    }

    pub fn validate(&self) -> Result<(), ServiceError> {
        if self.window_count as usize > self.windows.len() {
            return Err(ServiceError::InvalidParam);
        }

        for window in self.active_windows() {
            let flash_end = window.flash_end().ok_or(ServiceError::InvalidParam)?;
            window.cpu_end().ok_or(ServiceError::InvalidParam)?;
            if flash_end > self.size {
                return Err(ServiceError::InvalidParam);
            }
        }

        Ok(())
    }

    /// Return the single contiguous backing window, if the whole image has one.
    pub fn contiguous_window(&self) -> Option<FirmwareWindow> {
        if self.window_count == 1 {
            let window = self.windows[0];
            if window.flash_offset == 0 && window.size == self.size {
                return Some(window);
            }
        }
        None
    }

    /// Return the CPU-visible address for a logical firmware-image offset.
    pub fn translate(&self, offset: u64) -> Option<u64> {
        self.contiguous_chunk(offset, 1).map(|(addr, _)| addr)
    }

    /// Return the CPU-visible address if `offset..offset + len` lies wholly
    /// within one active window (first match wins).
    pub fn translate_range(&self, offset: u64, len: u64) -> Option<u64> {
        let end = offset.checked_add(len)?;
        if end > self.size {
            return None;
        }
        for window in self.active_windows() {
            let Some(win_end) = window.flash_end() else {
                continue;
            };
            if offset >= window.flash_offset && end <= win_end {
                return window.cpu_base.checked_add(offset - window.flash_offset);
            }
        }
        None
    }

    /// Return `(cpu_addr, chunk_len)` for the first active window containing
    /// `offset`, capped to `max_len`.
    pub fn contiguous_chunk(&self, offset: u64, max_len: u64) -> Option<(u64, u64)> {
        if max_len == 0 || offset >= self.size {
            return None;
        }
        for window in self.active_windows() {
            let Some(win_end) = window.flash_end() else {
                continue;
            };
            if offset >= window.flash_offset && offset < win_end {
                let cpu_addr = window.cpu_base.checked_add(offset - window.flash_offset)?;
                let available = win_end - offset;
                return Some((cpu_addr, available.min(max_len)));
            }
        }
        None
    }

    /// Return true if any active CPU-visible window overlaps `start..start + size`.
    pub fn overlaps_cpu_range(&self, start: u64, size: u64) -> bool {
        let Some(end) = start.checked_add(size) else {
            return true;
        };
        if size == 0 {
            return false;
        }
        self.active_windows().iter().any(|window| {
            window.size != 0
                && window
                    .cpu_end()
                    .is_none_or(|win_end| start < win_end && window.cpu_base < end)
        })
    }
}

pub trait FirmwareImageProvider: Send + Sync {
    fn firmware_image(&self) -> Result<FirmwareImage, ServiceError>;
}
