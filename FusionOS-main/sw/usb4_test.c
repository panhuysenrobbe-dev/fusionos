// usb4_test.c — USB4 Version 2.0 / Thunderbolt 5 on the X1: every tunnel at once, symmetric 80/80 and asymmetric
// 120/40, then PCIe alone, then everything again while the CPU copies memory. A Thunderbolt 5 dock model sits on the
// port (rtl/fx_tb5dock.v): an SSD on PCIe, a DisplayPort 2.1 monitor, a USB 3.2 camera.
// The CPU fills the TX buffers, starts the jobs, waits, and hashes every buffer (FNV-1a 64 over 64-bit words); the
// dock hashes what it received and what it sent; tools/usb4_check.py compares them and computes the link rates.
#include <stdint.h>
#define SYS  0x10000000UL
#define U4   0x10008000UL
#define R32(a) (*(volatile uint32_t *)(uintptr_t)(a))
#define R8(a)  (*(volatile uint8_t *)(uintptr_t)(a))
static void putc_(char c) { while (!(R8(SYS + 5) & 0x20)) ; R8(SYS) = c; }
static void puts_(const char *s) { while (*s) putc_(*s++); }
static void putd(uint64_t v) { char b[24]; int n = 0; do b[n++] = '0' + v % 10; while (v /= 10); while (n) putc_(b[--n]); }
static void putx64(uint64_t v) { for (int i = 60; i >= 0; i -= 4) putc_("0123456789abcdef"[(v >> i) & 15]); }
static uint64_t cycles(void) { uint64_t c; __asm__ volatile("csrr %0, mcycle" : "=r"(c)); return c; }

#define PTX  0x80400000UL     // PCIe write to the SSD
#define DPF  0x80800000UL     // DisplayPort frame
#define PRX  0x80C00000UL     // PCIe read from the SSD
#define URX  0x81000000UL     // USB3 camera stream
#define CPYS 0x81400000UL     // CPU memcpy source / destination (scenario 4)
#define RAD  0x10009000UL     // wireless hub
#ifdef QUICK                  // second simulator (Icarus): every size / 64, no Bluetooth job
#define Q 6
#else
#define Q 0
#endif
static const uint32_t RB[6] = {0x81800000u, 0x81880000u, 0x81900000u, 0x81980000u, 0x819A0000u, 0x819B0000u};
static const uint32_t RL[6] = {(1u << 19) >> Q, (1u << 18) >> Q, (1u << 19) >> Q, (1u << 17) >> Q, 256, 256};
static const char *RN[6] = {"wifi_rx", "wifi_tx", "5g_dl", "5g_ul", "bt_rx", "bt_tx"};
#define CPYD 0x81600000UL

static uint64_t fnv(uint64_t a, uint32_t bytes, uint32_t rep) {
    uint64_t h = 0xCBF29CE484222325ull;
    for (uint32_t r = 0; r < rep; r++)
        for (uint32_t i = 0; i < bytes; i += 8) h = (h ^ *(volatile uint64_t *)(uintptr_t)(a + i)) * 0x100000001B3ull;
    return h;
}
static void fill(uint64_t a, uint32_t bytes, uint64_t s) {
    for (uint32_t i = 0; i < bytes; i += 8) { s = s * 6364136223846793005ull + 1442695040888963407ull; *(volatile uint64_t *)(uintptr_t)(a + i) = s ^ (s >> 29); }
}
static const uint8_t K[] = {0x40, 0x44, 0x48, 0x4C, 0x50, 0x54, 0x58, 0x5C, 0x60, 0x64, 0x68, 0x6C, 0x70, 0x74, 0x78};
static const char *KN[] = {"ptx", "dp", "prx", "urx", "txl", "rxl", "txp", "rxp", "txll", "txllb", "rxll", "rxllb", "txb", "rxb", "stall"};

static void run(const char *name, int asym, uint32_t ptx, uint32_t dpb, uint32_t dpn, uint32_t prx, uint32_t urx, int cpu) {
    uint32_t c0[15], c1[15];
    R32(U4 + 0x00) = 1 | (asym ? 2 : 0);                   // also wakes the link from a low-power state
    while (R32(U4 + 0x84) & 0x13) ;                       // the speed runs start with the link in CL0
    for (int i = 0; i < 15; i++) c0[i] = R32(U4 + K[i]);
    R32(U4 + 0x08) = PTX; R32(U4 + 0x0C) = ptx;
    R32(U4 + 0x14) = PRX; R32(U4 + 0x18) = prx;
    R32(U4 + 0x20) = DPF; R32(U4 + 0x24) = dpb; R32(U4 + 0x28) = dpn;
    R32(U4 + 0x30) = URX; R32(U4 + 0x34) = urx;
    uint64_t t0 = cycles();
    if (prx) R32(U4 + 0x1C) = 1;
    if (urx) R32(U4 + 0x38) = 1;
    if (ptx) R32(U4 + 0x10) = 1;
    if (dpn) R32(U4 + 0x2C) = 1;
    uint64_t copied = 0;
    while (R32(U4 + 0x04) & 0xF0) {
        if (cpu) {                                         // the CPU copies 64 KB at a time meanwhile
            for (uint32_t i = 0; i < 65536; i += 8)
                *(volatile uint64_t *)(uintptr_t)(CPYD + i) = *(volatile uint64_t *)(uintptr_t)(CPYS + i);
            copied += 65536;
        }
    }
    uint64_t t = cycles() - t0;
    for (int i = 0; i < 15; i++) c1[i] = R32(U4 + K[i]) - c0[i];
    c1[0] = R32(U4 + 0x40); c1[1] = R32(U4 + 0x44); c1[2] = R32(U4 + 0x48); c1[3] = R32(U4 + 0x4C);
    puts_("USB4 name="); puts_(name); puts_(" asym="); putd(asym); puts_(" cyc="); putd(t);
    for (int i = 0; i < 15; i++) { puts_(" "); puts_(KN[i]); puts_("="); putd(c1[i]); }
    puts_(" cpu_copied="); putd(copied);
    puts_(" hptx="); putx64(ptx ? fnv(PTX, ptx, 1) : 0); puts_(" hdp="); putx64(dpn ? fnv(DPF, dpb, dpn) : 0);
    puts_(" hprx="); putx64(prx ? fnv(PRX, prx, 1) : 0); puts_(" hurx="); putx64(urx ? fnv(URX, urx, 1) : 0); puts_("\n");
}

// the radios at their peak rates (Wi-Fi 8 11.6 Gbps both ways, 5G-Advanced 14.8 down / 4.2 up, Bluetooth 7 HDT),
// alone or together with USB4 at full speed and the CPU copying memory
static void radios(const char *name, int with_usb4) {
    uint32_t u0[15], u1[15];
    for (int i = 0; i < 15; i++) u0[i] = R32(U4 + K[i]);
    uint64_t t0 = cycles(), copied = 0;
    for (int s = 0; s < 6; s++) { R32(RAD + 0x10 * s) = RB[s]; R32(RAD + 0x10 * s + 4) = RL[s]; }
    if (with_usb4) {
        R32(U4 + 0x00) = 1; while (R32(U4 + 0x84) & 0x13) ;
        R32(U4 + 0x08) = PTX; R32(U4 + 0x0C) = (1 << 20) >> Q; R32(U4 + 0x14) = PRX; R32(U4 + 0x18) = (1 << 20) >> Q;
        R32(U4 + 0x20) = DPF; R32(U4 + 0x24) = (1 << 19) >> Q; R32(U4 + 0x28) = 2; R32(U4 + 0x30) = URX; R32(U4 + 0x34) = (1 << 18) >> Q;
        R32(U4 + 0x1C) = 1; R32(U4 + 0x38) = 1; R32(U4 + 0x10) = 1; R32(U4 + 0x2C) = 1;
    }
    for (int s = 0; s < 6; s++) if (s < 4) R32(RAD + 0x10 * s + 8) = 1;
    uint32_t c_bt = 0;
    while ((R32(RAD + 0x60) & 0x0F) || (with_usb4 && (R32(U4 + 0x04) & 0xF0))) {
        if (with_usb4) {
            for (uint32_t i = 0; i < 65536; i += 8) *(volatile uint64_t *)(uintptr_t)(CPYD + i) = *(volatile uint64_t *)(uintptr_t)(CPYS + i);
            copied += 65536;
        }
    }
    uint64_t t = cycles() - t0;
    if (!with_usb4 && !Q) {                                 // Bluetooth alone (7.5 Mbps: 256 bytes take ~270,000 clocks)
        uint64_t b0 = cycles();
        R32(RAD + 0x48) = 1; R32(RAD + 0x58) = 1;
        while (R32(RAD + 0x60) & 0x30) ;
        c_bt = (uint32_t)(cycles() - b0);
    }
    puts_("RADIO name="); puts_(name); puts_(" cyc="); putd(t); puts_(" bt_cyc="); putd(c_bt); puts_(" stalls="); putd(R32(RAD + 0x64));
    puts_(" cpu_copied="); putd(copied);
    for (int s = 0; s < 6; s++) {
        if ((with_usb4 || Q) && s >= 4) continue;
        puts_(" "); puts_(RN[s]); puts_("="); putx64(fnv(RB[s], RL[s], 1));
    }
    puts_("\n");
    if (with_usb4) {
        for (int i = 0; i < 15; i++) u1[i] = R32(U4 + K[i]) - u0[i];
        u1[0] = R32(U4 + 0x40); u1[1] = R32(U4 + 0x44); u1[2] = R32(U4 + 0x48); u1[3] = R32(U4 + 0x4C);
        puts_("USB4 name=with_radios asym=0 cyc="); putd(t);
        for (int i = 0; i < 15; i++) { puts_(" "); puts_(KN[i]); puts_("="); putd(u1[i]); }
        puts_(" cpu_copied="); putd(copied);
        puts_(" hptx="); putx64(fnv(PTX, (1 << 20) >> Q, 1)); puts_(" hdp="); putx64(fnv(DPF, (1 << 19) >> Q, 2));
        puts_(" hprx="); putx64(fnv(PRX, (1 << 20) >> Q, 1)); puts_(" hurx="); putx64(fnv(URX, (1 << 18) >> Q, 1)); puts_("\n");
    }
}

// link power states: short SSD writes with long gaps (a phone syncing photos to a dock): the link drops to CL0s /
// CL1 / CL2 between them; each write's time from GO to done includes the exit time. cl=0 keeps the link in CL0.
__attribute__((unused)) static void clbursts(const char *name, uint32_t en) {
    R32(U4 + 0x00) = 1; R32(U4 + 0x80) = en;
    while (R32(U4 + 0x84) & 0x13) ;                       // start in CL0
    uint32_t k0[6], k1[6]; static const uint8_t CK[6] = {0x9C, 0x88, 0x8C, 0x90, 0x94, 0x98};
    for (int i = 0; i < 6; i++) k0[i] = R32(U4 + CK[i]);
    uint64_t sum = 0, mx = 0, t00 = cycles();
    for (int b = 0; b < 4; b++) {
        uint64_t g = cycles(); while (cycles() - g < 150000) ;        // 150 us idle
        R32(U4 + 0x08) = PTX; R32(U4 + 0x0C) = 4096;
        uint64_t t0 = cycles(); R32(U4 + 0x10) = 1;
        while (R32(U4 + 0x04) & 0x10) ;
        uint64_t t = cycles() - t0; sum += t; if (t > mx) mx = t;
    }
    uint64_t tot = cycles() - t00;
    for (int i = 0; i < 6; i++) k1[i] = R32(U4 + CK[i]) - k0[i];
    puts_("USB4CL name="); puts_(name); puts_(" bursts=4 avg_cyc="); putd(sum / 4); puts_(" max_cyc="); putd(mx);
    puts_(" total="); putd(tot); puts_(" cl0="); putd(k1[0]); puts_(" cl0s="); putd(k1[1]); puts_(" cl1="); putd(k1[2]);
    puts_(" cl2="); putd(k1[3]); puts_(" exits="); putd(k1[4]); puts_(" wait="); putd(k1[5]);
    puts_(" hptx="); putx64(fnv(PTX, 4096, 1)); puts_("\n");
    R32(U4 + 0x80) = 7;
}

void trap_handler(void) { puts_("unexpected trap\n"); R32(SYS + 4) = 99; for (;;) ; }

void hart_main(int hart) {
    if (hart) for (;;) __asm__ volatile("wfi");
    uint32_t cfg = R32(U4 + 0x7C);
    puts_("\nusb4_test: link "); putd(cfg & 255); puts_("/"); putd((cfg >> 8) & 255); puts_(" Gbps, DMA ports ");
    putd((cfg >> 16) & 255); puts_(" read + "); putd(cfg >> 24); puts_(" write\n");
    fill(PTX, (1 << 20) >> Q, 1); fill(DPF, (1 << 19) >> Q, 2); fill(CPYS, 65536, 3);
    for (int s = 1; s < 6; s += 2) fill(RB[s], RL[s], 10 + s);
    {   // CPU copy speed alone, for comparison with sym_all_cpu
        uint64_t t0 = cycles(), copied = 0;
        while (cycles() - t0 < (250000 >> Q)) {
            for (uint32_t i = 0; i < 65536; i += 8) *(volatile uint64_t *)(uintptr_t)(CPYD + i) = *(volatile uint64_t *)(uintptr_t)(CPYS + i);
            copied += 65536;
        }
        puts_("USB4CPU alone_cyc="); putd(cycles() - t0); puts_(" copied="); putd(copied); puts_("\n");
    }
    run("sym_all", 0, (1 << 20) >> Q, (1 << 19) >> Q, 2, (1 << 20) >> Q, (1 << 18) >> Q, 0);         // 80/80: SSD write + monitor | SSD read + camera
    run("asym_all", 1, (1 << 20) >> Q, (1 << 19) >> Q, 2, (1 << 19) >> Q, 0, 0);              // 120/40: monitor + SSD write | SSD read
    run("pcie_only", 0, (1 << 20) >> Q, 0, 0, (1 << 20) >> Q, 0, 0);                   // SSD alone: PCIe Gen4 x4 limit
    run("sym_all_cpu", 0, (1 << 20) >> Q, (1 << 19) >> Q, 2, (1 << 20) >> Q, (1 << 18) >> Q, 1);     // as sym_all, CPU copying memory meanwhile
    radios("radios_peak", 0);
    radios("everything", 1);                                         // radios + USB4 at full speed + CPU copy
#ifndef QUICK
    clbursts("cl_on", 7);
    clbursts("cl_off", 0);
#endif
    puts_("USB4 TEST DONE\n");
    R32(SYS + 4) = 0;
    for (;;) ;
}
