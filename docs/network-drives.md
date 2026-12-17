# Network drive browsing

`is_slow_volume` (`openpoly-index/src/volume.rs`) marks UNC paths and DRIVE_REMOTE drive letters. On those volumes the scanner pauses 5 ms between folders, and the backend pre-caches 256 px thumbnails after a scan.

Test: `scanner::tests::scans_real_smb_share` (ignored by default). Run it with OPX_SMB_DIR set to a UNC folder:

    set OPX_SMB_DIR=\\localhost\H$\opx-runs\index\share
    build.cmd test -p openpoly-index scans_real_smb_share -- --ignored --nocapture

Result over loopback SMB on Windows, with 20 materials of 3 maps each: the first scan took 294 ms. An unchanged rescan took 203 ms and rewrote 0 folders.

New-SmbShare needs elevation and failed with "Access is denied" in a non-elevated shell. The run used the built-in administrative share \\localhost\H$ instead, which is real SMB over loopback.

## Phase 2 run

New-SmbShare -Name opx-smb2 failed with Access is denied (no elevation), so the test ran again over the admin share \\localhost\H$\opx-runs\p2-index\share\t: 20 materials, first scan 229 ms, unchanged rescan 343 ms, 0 folders rewritten. Throttling (5 ms per folder) and thumbnail pre-cache were not timed separately.

