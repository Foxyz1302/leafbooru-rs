# 22 — Media cache, tmpfs and zram (desktop memory findings)

Date: 2026-11-27. Machine: 31.26 GiB RAM, CachyOS, kernel `7.4.0-rc4-1-cachyos-rc`,
btrfs root, zram-only swap (15.6 GiB, zstd), no disk swap.

## Symptom

- Swap sat at 12–13 GiB and never came back down. Per-process `VmSwap`
  summed to about 6 GiB, so most of it could not be attributed to any app.
- During builds swap rose while the RAM graph looked flat.
- When swap filled, the desktop lagged and eventually crashed, even though
  `free` reported more than half the RAM "available".

## Root cause

The GPUI shell cached downloaded media in `std::env::temp_dir()`:

```
/tmp/leafbooru-gpui-cache      5.6 GiB   (tmpfs)
```

`/tmp` is a 16 GiB tmpfs on this machine. tmpfs pages are anonymous and
swappable. With zram as the only swap device, every cached MP4 the kernel
evicted became compressed RAM. `fincore` showed **0 resident pages** for the
largest cached videos: all of them had been swapped into zram.

Measured accounting at the time:

| Metric | Value |
| --- | --- |
| swap device used (`swapon`) | 12.6 GiB |
| zram original size | 11.69 GiB |
| zram memory used (RAM) | **7.38 GiB** |
| zram `mem_limit` | 0 (unlimited) |
| zram `mem_used_max` | 8.48 GiB |
| sum of process `VmSwap` | 6.10 GiB |
| `/tmp/leafbooru-gpui-cache` | 5.60 GiB |

Deleting the cache alone:

```
zram_orig  11.69 GiB -> 6.16 GiB
zram_mem    7.38 GiB -> 1.89 GiB
swap used   12.6 GiB -> 7.1 GiB
MemFree     7.04 GiB -> 11.71 GiB
MemAvail   14.65 GiB -> 19.31 GiB
```

The missing swap was our own video cache: tmpfs pages are not mapped by a
process, so they appear in swap but never in any process's `VmSwap`. That is
also why the numbers never "added up" to the 13 GiB the user saw.

Two CachyOS defaults made this worse:

- `/usr/lib/udev/rules.d/30-zram.rules` forces `vm.swappiness=150` every time
  zram initialises (it overrides a plain `sysctl.d` value of 100). This is
  deliberate for zram-only systems: prefer paging out anon pages over
  dropping page cache.
- `zram-generator` was configured with `zram-size = 16007` and no
  `zram-resident-limit`, so zram had **no cap on resident RAM**. It had
  already grown to 8.5 GiB of RAM once.

The kernel never proactively swaps pages back in, so the cache stayed in
zram until the files were deleted. When zram's RAM cost pushed the machine
into real pressure, every allocation fell into direct reclaim and the
desktop lagged or the OOM killer fired — even with several GiB "free" on the
graphs, because zram's pages are RAM and count as used.

## Code fix

- `leafbooru_core::media_cache_dir()` (core/src/config.rs) is the single
  cache-root policy:
  - `LEAFBOORU_CACHE_DIR` when set (Android host: app cache dir),
  - otherwise `$XDG_CACHE_HOME/leafbooru/media` (fallback `~/.cache/...`),
  - **never** `temp_dir()`.
  Both the GPUI shell and the egui baseline use it.
- `DiskCache` now enforces a 2 GiB default cap (`DEFAULT_CACHE_LIMIT_BYTES`)
  with LRU eviction by mtime and 10 % hysteresis. The entry just written is
  never evicted, so a single oversized video still returns a usable path.

## Optional system tuning (recommended, needs sudo)

The app no longer creates the problem, but zram is still uncapped. Bound its
RAM cost so no future tmpfs/anon spike can eat 8.5 GiB again. In
`/etc/systemd/zram-generator.conf` (zram-generator 1.2.1; `zram-resident-limit`
is documented in `zram-generator.conf(5)` as "the maximum resident memory
limit of the zram device (or 0 for no limit)", default 0, independent of
writeback):

```ini
[zram0]
zram-size = 8192
zram-resident-limit = 4096
compression-algorithm = zstd
```

- 8 GiB compressed swap device, at most **4 GiB of real RAM**.
- Keep swappiness at 150: with a resident limit that behaviour is safe and
  keeps the page cache warm for builds. If a gentler value is wanted, add
  `/etc/udev/rules.d/99-zram-swappiness.rules` with
  `ACTION=="change", KERNEL=="zram0", ATTR{initstate}=="1", SYSCTL{vm.swappiness}="100"`
  (a `sysctl.d` file alone loses to `30-zram.rules`).
- Apply with a reboot; the generator only runs at boot.
- A disk swapfile is not required at 31 GiB RAM and would be tight on this
  btrfs (93 % data used). Add one only as an OOM safety net.

## Verify

```sh
swapon --show
awk '{printf "orig=%.2fG mem=%.2fG mem_limit=%d mem_used_max=%.2fG\n",
     $1/2^30,$3/2^30,$4,$5/2^30}' /sys/block/zram0/mm_stat
free -h
# Any tmpfs cache should be zero after the fix:
fincore --bytes /path/to/cached/file
```
