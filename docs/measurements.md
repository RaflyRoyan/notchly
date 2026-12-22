# Pengukuran Notchly

## Task 1: gerbang RAM prototipe pil (2026-12-22)

**Keputusan: mode default adalah WARP (penggambaran software).** Mode hardware
melewati batas 30 MB; WARP jauh di bawahnya.

### Lingkungan

- Windows build 26300, Intel Core i7-12700 (20 core logis), RAM 31,7 GB.
- Intel UHD Graphics 770, driver 32.0.101.5768. Ada juga driver layar virtual
  "USB Mobile Monitor Virtual Display" 2.0.0.1.
- Monitor utama 1920 x 1080, skala 100%.
- PC sedang dipakai dan RAM hampir penuh: sisa 0,8 sampai 2,2 GB selama
  pengukuran.

### Cara ukur

```powershell
cargo build --release
.\target\release\notchly.exe                 # WARP; tambahkan --hardware untuk GPU
.\scripts\measure.ps1 -ProcessName notchly   # diam 300 detik, lalu CPU 60 detik
```

`RAM` adalah private working set. `Commit` (private bytes) dan `WS` (seluruh
working set) dibaca terpisah setelah `measure.ps1` selesai, sebagai pembanding.

### Hasil

| Mode | Run | RAM (MB) | CPU (%) | `.exe` (MB) | Commit (MB) | WS (MB) |
|---|---|---|---|---|---|---|
| Hardware | 1 | 31,76 | 0,0026 | 0,21 | 50,84 | 54,07 |
| Hardware | 2 | 31,73 | 0,0000 | 0,21 | 50,86 | 54,04 |
| WARP | 1 | 3,11 | 0,0000 | 0,21 | 4,80 | 17,65 |
| WARP | 2 | 2,93 | 0,0000 | 0,21 | 4,47 | 17,47 |
| Build akhir, tanpa argumen (WARP) | 1 | 3,01 | 0,0000 | 0,21 | 4,57 | 17,55 |

Empat baris pertama diukur saat hardware masih default dan WARP dipilih dengan
`--warp` (argumen ini sekarang tidak dipakai lagi). Baris terakhir diukur setelah WARP dijadikan default.

Antar-run selisihnya di bawah 0,2 MB.

### Catatan

- Mode hardware melewati batas sekitar 1,75 MB.
- Saat RAM PC hampir penuh, Windows bisa memangkas working set. Karena itu
  angka RAM bisa lebih tinggi di PC yang lega. `Commit` WARP (di bawah 5 MB)
  menunjukkan pemakaian memori privatnya memang kecil.
- Angka ini untuk pil diam. CPU WARP saat animasi belum diukur.
- `--hardware` memakai GPU, untuk membandingkan lagi nanti.
