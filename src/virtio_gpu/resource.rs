//! Resource and scanout bookkeeping for the virtio-gpu 2D driver.
//!
//! The table is fixed-size and allocation-free. Resource identifiers are
//! monotonic (with wrap-around, skipping zero and occupied ids) so a stale id
//! is never silently reused while a slot is alive. Every supported format is
//! 32 bits per pixel, so the pitch must be exactly `width * 4`.

use crate::virtio_gpu::error::GpuError;
use crate::virtio_gpu::protocol::{GpuFormat, MAX_SCANOUTS, MemEntry, Rect};

/// Maximum number of resources tracked concurrently.
pub const MAX_RESOURCES: usize = 8;

/// Maximum number of backing segments attached to one resource.
pub const MAX_BACKING_ENTRIES: usize = 8;

/// Validated geometry and format of a 2D resource.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResourceSpec {
    width: u32,
    height: u32,
    format: GpuFormat,
}

impl ResourceSpec {
    /// Validate a resource geometry.
    ///
    /// Width and height must be non-zero and both `width * 4` and the total
    /// byte length must fit in `u32`.
    pub const fn new(width: u32, height: u32, format: GpuFormat) -> Result<Self, GpuError> {
        if width == 0 || height == 0 {
            return Err(GpuError::ZeroDimension);
        }
        let pitch = match width.checked_mul(GpuFormat::BYTES_PER_PIXEL) {
            Some(pitch) => pitch,
            None => return Err(GpuError::DimensionOverflow),
        };
        match pitch.checked_mul(height) {
            Some(_) => Ok(Self {
                width,
                height,
                format,
            }),
            None => Err(GpuError::DimensionOverflow),
        }
    }

    pub const fn width(self) -> u32 {
        self.width
    }

    pub const fn height(self) -> u32 {
        self.height
    }

    pub const fn format(self) -> GpuFormat {
        self.format
    }

    /// Row size in bytes; always `width * 4` for the supported formats.
    pub const fn pitch(self) -> u32 {
        self.width * GpuFormat::BYTES_PER_PIXEL
    }

    /// Total backing size in bytes.
    pub const fn byte_len(self) -> u32 {
        self.pitch() * self.height
    }

    /// Full-resource rectangle.
    pub const fn rect(self) -> Rect {
        Rect::new(0, 0, self.width, self.height)
    }
}

/// Attached backing memory: up to [`MAX_BACKING_ENTRIES`] DMA segments.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Backing {
    entries: [MemEntry; MAX_BACKING_ENTRIES],
    count: usize,
    pitch: u32,
}

impl Backing {
    /// Attached segments.
    pub fn entries(&self) -> &[MemEntry] {
        &self.entries[..self.count]
    }

    pub const fn count(&self) -> usize {
        self.count
    }

    pub const fn pitch(&self) -> u32 {
        self.pitch
    }

    /// Sum of the segment lengths in bytes.
    pub fn total_len(&self) -> u64 {
        self.entries().iter().fold(0u64, |total, entry| {
            total.saturating_add(u64::from(entry.length))
        })
    }
}

/// One created resource and, optionally, its attached backing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Resource {
    id: u32,
    spec: ResourceSpec,
    backing: Option<Backing>,
}

impl Resource {
    pub const fn id(self) -> u32 {
        self.id
    }

    pub const fn spec(self) -> ResourceSpec {
        self.spec
    }

    pub const fn backing(self) -> Option<Backing> {
        self.backing
    }
}

/// Fixed-capacity resource table plus scanout-to-resource assignments.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResourceTable {
    resources: [Option<Resource>; MAX_RESOURCES],
    scanouts: [Option<u32>; MAX_SCANOUTS],
    num_scanouts: u32,
    next_id: u32,
}

impl ResourceTable {
    /// Build a table for a device exposing `num_scanouts` scanouts.
    pub fn new(num_scanouts: u32) -> Result<Self, GpuError> {
        if num_scanouts == 0 || num_scanouts > MAX_SCANOUTS as u32 {
            return Err(GpuError::InvalidScanoutCount(num_scanouts));
        }
        Ok(Self {
            resources: [None; MAX_RESOURCES],
            scanouts: [None; MAX_SCANOUTS],
            num_scanouts,
            next_id: 1,
        })
    }

    pub const fn num_scanouts(&self) -> u32 {
        self.num_scanouts
    }

    pub fn resource_count(&self) -> usize {
        self.resources.iter().flatten().count()
    }

    /// Look up a live resource.
    pub fn get(&self, resource_id: u32) -> Option<&Resource> {
        self.resources
            .iter()
            .flatten()
            .find(|resource| resource.id == resource_id)
    }

    /// Allocate a resource slot and a fresh identifier.
    ///
    /// Identifiers start at one and increase monotonically; zero is never
    /// handed out and occupied ids are skipped after wrap-around.
    pub fn allocate(&mut self, spec: ResourceSpec) -> Result<u32, GpuError> {
        if self.resources.iter().all(Option::is_some) {
            return Err(GpuError::NoFreeResource);
        }
        let mut id = if self.next_id == 0 { 1 } else { self.next_id };
        while self.get(id).is_some() {
            id = if id == u32::MAX { 1 } else { id + 1 };
        }
        let slot = self
            .resources
            .iter_mut()
            .find(|slot| slot.is_none())
            .ok_or(GpuError::NoFreeResource)?;
        *slot = Some(Resource {
            id,
            spec,
            backing: None,
        });
        self.next_id = if id == u32::MAX { 1 } else { id + 1 };
        Ok(id)
    }

    /// Remove a resource and clear every scanout pointing at it.
    pub fn remove(&mut self, resource_id: u32) -> Result<Resource, GpuError> {
        let index = self
            .resources
            .iter()
            .position(|slot| matches!(slot, Some(resource) if resource.id == resource_id))
            .ok_or(GpuError::ResourceNotFound(resource_id))?;
        let resource = self
            .resources
            .get_mut(index)
            .and_then(Option::take)
            .ok_or(GpuError::ResourceNotFound(resource_id))?;
        self.clear_scanouts_for(resource_id);
        Ok(resource)
    }

    /// Validate that `entries` can back the resource with a 32bpp `pitch`.
    pub fn validate_backing(
        &self,
        resource_id: u32,
        entries: &[MemEntry],
        pitch: u32,
    ) -> Result<(), GpuError> {
        let resource = self
            .get(resource_id)
            .ok_or(GpuError::ResourceNotFound(resource_id))?;
        if resource.backing.is_some() {
            return Err(GpuError::AlreadyAttached(resource_id));
        }
        if entries.is_empty() || entries.len() > MAX_BACKING_ENTRIES {
            return Err(GpuError::TooManyEntries {
                count: entries.len(),
                max: MAX_BACKING_ENTRIES,
            });
        }
        let expected = resource.spec.pitch();
        if pitch != expected {
            return Err(GpuError::PitchMismatch {
                expected,
                actual: pitch,
            });
        }
        let mut total = 0u64;
        for (index, entry) in entries.iter().enumerate() {
            if entry.addr == 0 || entry.length == 0 {
                return Err(GpuError::InvalidBacking { index });
            }
            let end = entry
                .addr
                .checked_add(u64::from(entry.length))
                .ok_or(GpuError::InvalidBacking { index })?;
            if end == 0 {
                return Err(GpuError::InvalidBacking { index });
            }
            total = total
                .checked_add(u64::from(entry.length))
                .ok_or(GpuError::InvalidBacking { index })?;
        }
        let required = u64::from(resource.spec.byte_len());
        if total < required {
            return Err(GpuError::BackingTooSmall {
                required,
                provided: total,
            });
        }
        Ok(())
    }

    /// Attach backing memory after validation.
    pub fn attach(
        &mut self,
        resource_id: u32,
        entries: &[MemEntry],
        pitch: u32,
    ) -> Result<(), GpuError> {
        self.validate_backing(resource_id, entries, pitch)?;
        let resource = self
            .resources
            .iter_mut()
            .flatten()
            .find(|resource| resource.id == resource_id)
            .ok_or(GpuError::ResourceNotFound(resource_id))?;
        let mut array = [MemEntry::ZERO; MAX_BACKING_ENTRIES];
        for (slot, entry) in array.iter_mut().zip(entries.iter()) {
            *slot = *entry;
        }
        resource.backing = Some(Backing {
            entries: array,
            count: entries.len(),
            pitch,
        });
        Ok(())
    }

    /// Detach the backing memory of a resource.
    pub fn detach(&mut self, resource_id: u32) -> Result<(), GpuError> {
        let resource = self
            .resources
            .iter_mut()
            .flatten()
            .find(|resource| resource.id == resource_id)
            .ok_or(GpuError::ResourceNotFound(resource_id))?;
        match resource.backing.take() {
            Some(_) => Ok(()),
            None => Err(GpuError::NotAttached(resource_id)),
        }
    }

    /// Bind a resource to a scanout, or disable it with `resource_id == 0`.
    pub fn set_scanout(&mut self, scanout_id: u32, resource_id: u32) -> Result<(), GpuError> {
        if scanout_id >= self.num_scanouts {
            return Err(GpuError::InvalidScanout(scanout_id));
        }
        if resource_id != 0 && self.get(resource_id).is_none() {
            return Err(GpuError::ResourceNotFound(resource_id));
        }
        let index =
            usize::try_from(scanout_id).map_err(|_| GpuError::InvalidScanout(scanout_id))?;
        let slot = self
            .scanouts
            .get_mut(index)
            .ok_or(GpuError::InvalidScanout(scanout_id))?;
        *slot = if resource_id == 0 {
            None
        } else {
            Some(resource_id)
        };
        Ok(())
    }

    /// Resource currently shown on a scanout, if any.
    pub fn scanout(&self, scanout_id: u32) -> Option<u32> {
        if scanout_id >= self.num_scanouts {
            return None;
        }
        let index = usize::try_from(scanout_id).ok()?;
        self.scanouts.get(index).copied().flatten()
    }

    /// Clear every scanout that references `resource_id`.
    pub fn clear_scanouts_for(&mut self, resource_id: u32) {
        for slot in &mut self.scanouts {
            if *slot == Some(resource_id) {
                *slot = None;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(width: u32, height: u32) -> ResourceSpec {
        match ResourceSpec::new(width, height, GpuFormat::B8G8R8A8Unorm) {
            Ok(spec) => spec,
            Err(error) => panic!("test spec rejected: {error}"),
        }
    }

    fn table() -> ResourceTable {
        match ResourceTable::new(4) {
            Ok(table) => table,
            Err(error) => panic!("test table rejected: {error}"),
        }
    }

    #[test]
    fn spec_validates_dimensions_and_computes_32bpp_pitch() {
        let hd = spec(1920, 1080);
        assert_eq!(hd.width(), 1920);
        assert_eq!(hd.height(), 1080);
        assert_eq!(hd.format(), GpuFormat::B8G8R8A8Unorm);
        assert_eq!(hd.pitch(), 7680);
        assert_eq!(hd.byte_len(), 7680 * 1080);
        assert_eq!(hd.rect(), Rect::new(0, 0, 1920, 1080));

        assert_eq!(
            ResourceSpec::new(0, 1, GpuFormat::B8G8R8A8Unorm),
            Err(GpuError::ZeroDimension)
        );
        assert_eq!(
            ResourceSpec::new(1, 0, GpuFormat::B8G8R8A8Unorm),
            Err(GpuError::ZeroDimension)
        );
        assert_eq!(
            ResourceSpec::new(u32::MAX / 4 + 1, 1, GpuFormat::R8G8B8A8Unorm),
            Err(GpuError::DimensionOverflow)
        );
        assert_eq!(
            ResourceSpec::new(65_536, 65_536, GpuFormat::R8G8B8A8Unorm),
            Err(GpuError::DimensionOverflow)
        );
    }

    #[test]
    fn allocation_is_monotonic_and_exhausts_gracefully() {
        let mut table = table();
        let first = table.allocate(spec(4, 4));
        let second = table.allocate(spec(8, 8));
        assert_eq!(first, Ok(1));
        assert_eq!(second, Ok(2));
        assert_eq!(table.resource_count(), 2);
        assert_eq!(
            table.get(1).map(|resource| resource.spec()),
            Some(spec(4, 4))
        );
        assert!(table.get(0).is_none());

        assert_eq!(table.remove(1).map(Resource::id), Ok(1));
        assert!(table.get(1).is_none());
        assert_eq!(table.allocate(spec(16, 16)), Ok(3));

        for index in 0..(MAX_RESOURCES - 2) {
            let id = match table.allocate(spec(1, 1)) {
                Ok(id) => id,
                Err(error) => panic!("allocation {index} failed: {error}"),
            };
            assert_ne!(id, 0);
        }
        assert_eq!(table.resource_count(), MAX_RESOURCES);
        assert_eq!(table.allocate(spec(1, 1)), Err(GpuError::NoFreeResource));
    }

    #[test]
    fn attach_checks_pitch_size_addresses_and_count() {
        let mut table = table();
        let id = match table.allocate(spec(4, 4)) {
            Ok(id) => id,
            Err(error) => panic!("allocation failed: {error}"),
        };
        let full = [MemEntry::new(0x1000, 64)];
        assert_eq!(table.attach(id, &full, 16), Ok(()));
        assert_eq!(
            table.attach(id, &full, 16),
            Err(GpuError::AlreadyAttached(id))
        );
        assert_eq!(table.detach(id), Ok(()));
        assert_eq!(table.detach(id), Err(GpuError::NotAttached(id)));

        assert_eq!(
            table.attach(id, &[], 16),
            Err(GpuError::TooManyEntries { count: 0, max: 8 })
        );
        assert_eq!(
            table.attach(id, &full, 8),
            Err(GpuError::PitchMismatch {
                expected: 16,
                actual: 8
            })
        );
        let small = [MemEntry::new(0x1000, 63)];
        assert_eq!(
            table.attach(id, &small, 16),
            Err(GpuError::BackingTooSmall {
                required: 64,
                provided: 63
            })
        );
        let null = [MemEntry::new(0, 64)];
        assert_eq!(
            table.attach(id, &null, 16),
            Err(GpuError::InvalidBacking { index: 0 })
        );
        let empty = [MemEntry::new(0x1000, 0)];
        assert_eq!(
            table.attach(id, &empty, 16),
            Err(GpuError::InvalidBacking { index: 0 })
        );
        let wrap = [MemEntry::new(u64::MAX, 16)];
        assert_eq!(
            table.attach(id, &wrap, 16),
            Err(GpuError::InvalidBacking { index: 0 })
        );

        let many = [MemEntry::new(0x1000, 8); MAX_BACKING_ENTRIES + 1];
        assert_eq!(
            table.attach(id, &many, 16),
            Err(GpuError::TooManyEntries {
                count: MAX_BACKING_ENTRIES + 1,
                max: MAX_BACKING_ENTRIES
            })
        );
    }

    #[test]
    fn split_backing_sums_segments() {
        let mut table = table();
        let id = match table.allocate(spec(8, 8)) {
            Ok(id) => id,
            Err(error) => panic!("allocation failed: {error}"),
        };
        let entries = [
            MemEntry::from_phys(kernel_core::mem::PhysAddr::new(0x1000), 128),
            MemEntry::new(0x2000, 128),
        ];
        assert_eq!(table.attach(id, &entries, 32), Ok(()));
        let resource = match table.get(id) {
            Some(resource) => resource,
            None => panic!("resource disappeared"),
        };
        let backing = match resource.backing() {
            Some(backing) => backing,
            None => panic!("backing missing"),
        };
        assert_eq!(backing.count(), 2);
        assert_eq!(backing.pitch(), 32);
        assert_eq!(backing.total_len(), 256);
        assert_eq!(backing.entries().len(), 2);
        assert_eq!(backing.entries()[1].addr, 0x2000);
    }

    #[test]
    fn scanouts_validate_bounds_and_live_resources() {
        let mut table = table();
        assert_eq!(
            ResourceTable::new(0).err(),
            Some(GpuError::InvalidScanoutCount(0))
        );
        assert_eq!(
            ResourceTable::new((MAX_SCANOUTS + 1) as u32).err(),
            Some(GpuError::InvalidScanoutCount((MAX_SCANOUTS + 1) as u32))
        );

        let id = match table.allocate(spec(4, 4)) {
            Ok(id) => id,
            Err(error) => panic!("allocation failed: {error}"),
        };
        assert_eq!(table.set_scanout(0, id), Ok(()));
        assert_eq!(table.scanout(0), Some(id));
        assert_eq!(table.set_scanout(0, 0), Ok(()));
        assert_eq!(table.scanout(0), None);
        assert_eq!(table.set_scanout(4, 0), Err(GpuError::InvalidScanout(4)));
        assert_eq!(
            table.set_scanout(0, 99),
            Err(GpuError::ResourceNotFound(99))
        );
        assert_eq!(
            table.set_scanout(u32::MAX, 0),
            Err(GpuError::InvalidScanout(u32::MAX))
        );

        assert_eq!(table.set_scanout(1, id), Ok(()));
        assert_eq!(table.set_scanout(2, id), Ok(()));
        assert_eq!(table.remove(id).map(Resource::id), Ok(id));
        assert_eq!(table.scanout(1), None);
        assert_eq!(table.scanout(2), None);
    }

    #[test]
    fn ids_wrap_without_colliding_with_live_resources() {
        let mut table = table();
        table.next_id = u32::MAX;
        let last = match table.allocate(spec(1, 1)) {
            Ok(id) => id,
            Err(error) => panic!("allocation failed: {error}"),
        };
        assert_eq!(last, u32::MAX);
        let wrapped = match table.allocate(spec(1, 1)) {
            Ok(id) => id,
            Err(error) => panic!("allocation failed: {error}"),
        };
        assert_eq!(wrapped, 1);
        assert_ne!(table.get(1).map(|resource| resource.id()), Some(u32::MAX));
    }
}
