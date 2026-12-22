# Notchly: rancangan versi 1

Tanggal: 2026-12-22
Status: disetujui

Nama "Notchly" dipilih pengguna untuk pemakaian pribadi. Aplikasi notch lain sudah memakai nama ini.

## Tujuan

Membuat notch interaktif untuk Windows seperti [Poni](https://poni.web.id/), ditulis dengan Rust dan lebih ringan. Poni sudah memakai Rust melalui Tauri, dengan UI di dalam WebView2. Notchly menghilangkan WebView dan menggambar UI secara native.

### Yang dikerjakan

- Pil di tengah atas layar yang membesar saat disorot mouse.
- Jam, kontrol musik, volume, dan timer/Pomodoro.
- Satu file `.exe` tanpa installer.

### Yang tidak dikerjakan di versi 1

Dock, AI, kalender, lirik, jadwal shalat, pairing HP, sistem plugin, auto-update, macOS, dan Linux.

### Yang membuat proyek ini gagal

- Tidak lebih ringan daripada Poni saat diukur di PC yang sama.
- Merebut fokus keyboard atau menghalangi klik di luar pil.
- Tetap menggambar atau melakukan polling saat tidak ada perubahan.

## Batasan

- Windows 10/11 64-bit.
- Tanpa WebView dan tanpa akses internet.
- Nama, ikon, dan kode dibuat sendiri. Lisensi Poni tidak ditemukan di halaman repo yang dibaca, jadi kode dan asetnya tidak disalin.

## Pendekatan

| Pendekatan | Kelebihan | Kekurangan |
|---|---|---|
| **`windows-rs` + Direct2D/DirectComposition (dipilih)** | Dependensi paling sedikit, kontrol penuh atas penggambaran | Khusus Windows, layout dan animasi ditulis manual |
| Slint | UI lebih cepat dibuat, lintas OS | Runtime tambahan, efek khusus Windows lebih terbatas |
| Tauri | Pengembangan paling cepat | Tetap memakai WebView2, sehingga tujuan utama tidak tercapai |

Pendekatan pertama dipilih karena bobot ringan adalah alasan utama proyek ini.

## Tampilan

Diam, sekitar 200 x 32 px pada skala 100%:

```text
              ( 14:32      ♪ ▮▮▯ )
```

Disorot, sekitar 420 x 150 px:

```text
      +------------------------------------+
      | [sampul]  Judul lagu         14:32 |
      | [      ]  Nama artis               |
      |           |<    ||    >|           |
      | Vol ======o---      Fokus 24:10 || |
      +------------------------------------+
```

- Bentuk hitam solid, sudut bawah membulat, menempel di tepi atas layar.
- Font Segoe UI Variable, dengan cadangan Segoe UI.
- Animasi buka dan tutup sekitar 200 ms. Jika animasi Windows dimatikan, perubahan terjadi langsung.
- Pil menunggu 300 ms sebelum menutup agar tidak berkedip saat mouse melewati tepinya.
- Ukuran mengikuti DPI monitor.

## Perilaku

### Jendela

- Muncul di monitor utama, selalu di atas, tidak tampil di taskbar atau Alt+Tab, dan tidak mengambil fokus.
- Ukuran jendela mengikuti ukuran pil. Selama animasi, jendela memakai ukuran terbesar. Area lain di layar tetap bisa diklik.
- Tersembunyi saat aplikasi di monitor utama memakai fullscreen, lalu muncul lagi setelahnya.
- Menyesuaikan posisi saat resolusi, DPI, atau monitor utama berubah.

### Musik

- Mengikuti sesi media aktif Windows, misalnya Spotify atau browser.
- Menampilkan judul, artis, dan sampul, serta tombol sebelumnya, play/pause, dan berikutnya.
- Tombol yang tidak didukung aplikasi musik tampil redup.
- Tanpa sesi media, bagian ini menampilkan "Tidak ada musik".

### Volume

- Slider mengatur volume perangkat output default. Klik ikon untuk mute.
- Mengikuti perubahan volume dari luar dan pergantian perangkat output.

### Timer

- Pilihan: Pomodoro 25/5 menit, atau timer 5, 10, 15, dan 30 menit.
- Bisa dimulai, dijeda, dan direset. Sisa waktu tampil di pil kecil selama timer berjalan.
- Saat selesai, pil membuka selama 5 detik dan memutar suara notifikasi Windows.
- Fase Pomodoro berikutnya tidak mulai sendiri.
- Waktu tetap dihitung saat PC sleep. Timer tidak disimpan setelah aplikasi ditutup.

### Tray

Menu berisi: tampilkan/sembunyikan, jalankan saat Windows menyala, format jam 12/24, dan keluar. Autostart mati secara default. Versi 1 tidak punya jendela pengaturan.

## Teknis

Satu proses. Thread UI menjalankan message loop Win32. Callback dari Windows mengirim pesan ke thread UI, yang menjadi satu-satunya pemilik state.

| Modul | Tugas |
|---|---|
| `window` | Jendela, input mouse, DPI, monitor, fullscreen |
| `render` | Direct3D 11, Direct2D, DirectWrite, DirectComposition |
| `ui` | Layout, area klik, dan animasi, tanpa memanggil API Windows |
| `state` | State aplikasi dan aturan perubahannya |
| `media` | Sesi musik melalui `GlobalSystemMediaTransportControlsSessionManager` |
| `volume` | `IAudioEndpointVolume` dan callback perubahan |
| `timer` | Logika timer dan Pomodoro, tanpa memanggil API Windows |
| `tray` | Ikon, menu, dan autostart |
| `config` | Pengaturan di `%APPDATA%\Notchly\config.toml` |

### Aturan hemat daya

- Gambar ulang hanya setelah state berubah atau selama animasi berjalan.
- Jam bangun sekali per menit. Timer yang berjalan dan terlihat bangun sekali per detik.
- Musik, volume, dan fullscreen memakai event.
- Sampul dikecilkan ke ukuran tampil. Hanya satu sampul yang disimpan di memori.
- Saat tersembunyi, tidak ada penggambaran.

### Penanganan gangguan

- Musik atau volume tidak tersedia: bagian itu nonaktif, bagian lain tetap berjalan.
- Perangkat grafis hilang: sumber daya grafis dibuat ulang.
- Pengaturan rusak: pakai nilai default dan simpan file lama sebagai `config.toml.bak`.
- Aplikasi dijalankan dua kali: instance kedua langsung keluar.
- Error dicatat di `%APPDATA%\Notchly\notchly.log`, maksimal 1 MB.

## Target ukuran

Diukur pada build release, setelah diam 5 menit, dan dibandingkan dengan Poni di PC yang sama. Seluruh proses WebView2 milik Poni ikut dihitung.

| Ukuran | Target |
|---|---|
| RAM (private working set) | Di bawah 30 MB |
| CPU saat diam | Rata-rata di bawah 0,1% |
| Ukuran `.exe` | Di bawah 5 MB |

**Risiko utama:** driver GPU ikut memakai RAM di dalam proses, dan jumlahnya berbeda di tiap PC. Karena itu, langkah pertama adalah prototipe berupa jendela dan pil saja, lalu diukur. Jika melewati 30 MB, bandingkan dengan penggambaran software sebelum membuat fitur lain.

## Pengujian

- Unit test: timer, state, layout, area klik, animasi, dan config.
- Uji manual: Spotify dan browser, ganti perangkat audio, fullscreen, sleep/resume, skala 100/150/200%, dan ganti monitor utama.
- Ukur RAM, CPU, dan ukuran file sebelum rilis.

## Diserahkan ke pembuat

Warna aksen, bentuk ikon, kurva animasi, jarak antar elemen, dan crate kecil untuk TOML serta log.
