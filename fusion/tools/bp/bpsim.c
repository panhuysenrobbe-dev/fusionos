// Trace-driven branch predictor study for the Fusion OoO core.
// Input: brtrace.txt from an FX_BRTRACE build (pc kind/taken/call/ret next mispredicted).
// Models: gshare (current core), TAGE (bimodal base + N tagged tables, geometric histories, useful bits),
// and an indirect-target cache for non-return jalr. Reports mispredictions per 1000 branches and totals.
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <stdint.h>
typedef uint64_t u64; typedef uint32_t u32;
typedef struct { u64 pc, next; int jump, tk, call, ret, mis; } Rec;
static Rec *T; static long NT;
static void load(const char *fn) {
    FILE *f = fopen(fn, "r"); char k[8]; long cap = 1 << 20; T = malloc(cap * sizeof(Rec));
    Rec r; while (fscanf(f, "%lx %4s %lx %d", &r.pc, k, &r.next, &r.mis) == 4) {
        r.jump = k[0] - '0'; r.tk = k[1] - '0'; r.call = k[2] - '0'; r.ret = k[3] - '0';
        if (NT == cap) { cap *= 2; T = realloc(T, cap * sizeof(Rec)); }
        T[NT++] = r;
    }
    fclose(f);
}
// ---------------- history: 256 bits, bit 0 newest
typedef struct { u64 w[4]; } Hist;
static void hpush(Hist *h, int b) { for (int i = 3; i > 0; i--) h->w[i] = (h->w[i] << 1) | (h->w[i - 1] >> 63); h->w[0] = (h->w[0] << 1) | (u64)b; }
static int hbit(const Hist *h, int i) { return (h->w[i >> 6] >> (i & 63)) & 1; }
static u32 fold(const Hist *h, int len, int bits) { u32 r = 0; for (int i = 0; i < len; i++) r ^= (u32)hbit(h, i) << (i % bits); return r; }
// ---------------- gshare
static long run_gshare(int gb) {
    int n = 1 << gb; unsigned char *c = calloc(n, 1); u32 g = 0; long mis = 0;
    for (long i = 0; i < NT; i++) { Rec *r = &T[i]; if (r->jump) continue;
        u32 x = ((r->pc >> 1) ^ g) & (n - 1); int p = c[x] >= 2;
        if (p != r->tk) mis++;
        if (r->tk) { if (c[x] < 3) c[x]++; } else if (c[x] > 0) c[x]--;
        g = ((g << 1) | r->tk) & (n - 1); }
    free(c); return mis;
}
// ---------------- TAGE
typedef struct { short ctr; unsigned short tag; unsigned char u; } TE;
typedef struct { int nt, lb, lt, tb, hl[8]; TE *t[8]; signed char *base; int use_alt; long cnt; } Tage;
static void tinit(Tage *p, int nt, int lb, int lt, int tb, int minh, int maxh) {
    memset(p, 0, sizeof *p); p->nt = nt; p->lb = lb; p->lt = lt; p->tb = tb;
    p->base = calloc(1 << lb, 1);
    for (int i = 0; i < nt; i++) {
        p->hl[i] = (nt == 1) ? minh : (int)(minh * __builtin_pow((double)maxh / minh, (double)i / (nt - 1)) + 0.5);
        p->t[i] = calloc(1 << lt, sizeof(TE));
    }
}
static u32 tidx(Tage *p, int i, u64 pc, Hist *h) { return ((pc >> 1) ^ (pc >> (1 + p->lt)) ^ fold(h, p->hl[i], p->lt) ^ (i * 0x9E5)) & ((1 << p->lt) - 1); }
static u32 ttag(Tage *p, int i, u64 pc, Hist *h) { return ((pc >> 1) ^ fold(h, p->hl[i], p->tb) ^ (fold(h, p->hl[i], p->tb - 1) << 1)) & ((1 << p->tb) - 1); }
static long run_tage(Tage *p) {
    Hist h = {0}; long mis = 0; u32 seed = 1;
    for (long n = 0; n < NT; n++) { Rec *r = &T[n]; if (r->jump) continue;
        u64 pc = r->pc; u32 ix[8], tg[8]; int prov = -1, alt = -1;
        for (int i = 0; i < p->nt; i++) { ix[i] = tidx(p, i, pc, &h); tg[i] = ttag(p, i, pc, &h); }
        for (int i = p->nt - 1; i >= 0; i--) if (p->t[i][ix[i]].tag == tg[i]) { if (prov < 0) prov = i; else { alt = i; break; } }
        u32 bx = (pc >> 1) & ((1 << p->lb) - 1);
        int basep = p->base[bx] >= 0;
        int altp = alt >= 0 ? p->t[alt][ix[alt]].ctr >= 0 : basep;
        int pred = altp, provp = altp;
        if (prov >= 0) { TE *e = &p->t[prov][ix[prov]]; provp = e->ctr >= 0;
            int weak = (e->ctr == 0 || e->ctr == -1);
            pred = (weak && e->u == 0 && p->use_alt >= 0) ? altp : provp; }
        int tk = r->tk; if (pred != tk) mis++;
        // update
        if (prov >= 0) { TE *e = &p->t[prov][ix[prov]];
            int weak = (e->ctr == 0 || e->ctr == -1);
            if (weak && e->u == 0 && provp != altp) { if (altp == tk) { if (p->use_alt < 7) p->use_alt++; } else if (p->use_alt > -8) p->use_alt--; }
            if (tk) { if (e->ctr < 3) e->ctr++; } else if (e->ctr > -4) e->ctr--;
            if (provp != altp) { if (provp == tk) { if (e->u < 3) e->u++; } else if (e->u > 0) e->u--; }
            if (alt < 0) { signed char *b = &p->base[bx]; if (tk) { if (*b < 1) (*b)++; } else if (*b > -2) (*b)--; }
        } else { signed char *b = &p->base[bx]; if (tk) { if (*b < 1) (*b)++; } else if (*b > -2) (*b)--; }
        if (pred != tk && prov < p->nt - 1) {          // allocate in a longer table
            int done = 0; seed = seed * 1103515245 + 12345; int start = prov + 1 + ((seed >> 16) & 1 && prov + 2 < p->nt);
            for (int i = start; i < p->nt && !done; i++) if (p->t[i][ix[i]].u == 0) {
                p->t[i][ix[i]].tag = tg[i]; p->t[i][ix[i]].ctr = tk ? 0 : -1; p->t[i][ix[i]].u = 0; done = 1; }
            if (!done) for (int i = prov + 1; i < p->nt; i++) if (p->t[i][ix[i]].u > 0) p->t[i][ix[i]].u--;
        }
        if (++p->cnt % (1 << 18) == 0) for (int i = 0; i < p->nt; i++) for (int k = 0; k < (1 << p->lt); k++) p->t[i][k].u >>= 1;
        hpush(&h, tk);
    }
    return mis;
}
// ---------------- indirect jumps (non-return jalr): last-target cache indexed by pc (^ path history)
static long run_ind(int bits, int usehist) {
    int n = 1 << bits; u64 *tg = calloc(n, 8); long mis = 0; u32 ph = 0;
    for (long i = 0; i < NT; i++) { Rec *r = &T[i];
        if (!r->jump) { ph = (ph << 1) | r->tk; continue; }
        if (r->ret || r->mis == 0) continue;          // returns: RAS; jal: always right (mis == 0 in the trace)
        u32 x = ((r->pc >> 1) ^ (usehist ? (ph & 0xFF) * 0x3 : 0)) & (n - 1);
        if (tg[x] != r->next) mis++;
        tg[x] = r->next;
    }
    free(tg); return mis;
}

// ---------------- TAGE with delayed, re-reading update (what the core does: train at commit through a FIFO)
static int tpredict(Tage *p, u64 pc, Hist *h, int *provp_o, int *altp_o, int *prov_o, int *alt_o, u32 *ix, u32 *tg) {
    int prov = -1, alt = -1;
    for (int i = 0; i < p->nt; i++) { ix[i] = tidx(p, i, pc, h); tg[i] = ttag(p, i, pc, h); }
    for (int i = p->nt - 1; i >= 0; i--) if (p->t[i][ix[i]].tag == tg[i]) { if (prov < 0) prov = i; else { alt = i; break; } }
    u32 bx = (pc >> 1) & ((1 << p->lb) - 1); int basep = p->base[bx] >= 0;
    int altp = alt >= 0 ? p->t[alt][ix[alt]].ctr >= 0 : basep, pred = altp, provp = altp;
    if (prov >= 0) { TE *e = &p->t[prov][ix[prov]]; provp = e->ctr >= 0; int weak = (e->ctr == 0 || e->ctr == -1);
        pred = (weak && e->u == 0 && p->use_alt >= 0) ? altp : provp; }
    *provp_o = provp; *altp_o = altp; *prov_o = prov; *alt_o = alt; return pred;
}
static void tupdate(Tage *p, u64 pc, Hist *h, int tk, u32 *seed) {
    u32 ix[8], tg[8]; int provp, altp, prov, alt;
    int pred = tpredict(p, pc, h, &provp, &altp, &prov, &alt, ix, tg);
    u32 bx = (pc >> 1) & ((1 << p->lb) - 1);
    if (prov >= 0) { TE *e = &p->t[prov][ix[prov]]; int weak = (e->ctr == 0 || e->ctr == -1);
        if (weak && e->u == 0 && provp != altp) { if (altp == tk) { if (p->use_alt < 7) p->use_alt++; } else if (p->use_alt > -8) p->use_alt--; }
        if (tk) { if (e->ctr < 3) e->ctr++; } else if (e->ctr > -4) e->ctr--;
        if (provp != altp) { if (provp == tk) { if (e->u < 3) e->u++; } else if (e->u > 0) e->u--; }
        if (alt < 0) { signed char *b = &p->base[bx]; if (tk) { if (*b < 1) (*b)++; } else if (*b > -2) (*b)--; }
    } else { signed char *b = &p->base[bx]; if (tk) { if (*b < 1) (*b)++; } else if (*b > -2) (*b)--; }
    if (pred != tk && prov < p->nt - 1) {
        int done = 0; *seed = *seed * 1103515245 + 12345; int start = prov + 1 + ((*seed >> 16) & 1 && prov + 2 < p->nt);
        for (int i = start; i < p->nt && !done; i++) if (p->t[i][ix[i]].u == 0) { p->t[i][ix[i]].tag = tg[i]; p->t[i][ix[i]].ctr = tk ? 0 : -1; done = 1; }
        if (!done) for (int i = prov + 1; i < p->nt; i++) if (p->t[i][ix[i]].u > 0) p->t[i][ix[i]].u--;
    }
    if (++p->cnt % (1 << 18) == 0) for (int i = 0; i < p->nt; i++) for (int k = 0; k < (1 << p->lt); k++) p->t[i][k].u >>= 1;
}
static long run_tage_lag(Tage *p, int lag) {
    Hist h = {0}; long mis = 0; u32 seed = 1; int L = lag + 1;
    Hist *qh = calloc(L, sizeof(Hist)); u64 *qpc = calloc(L, 8); int *qtk = calloc(L, sizeof(int)); long nq = 0;
    for (long n = 0; n < NT; n++) { Rec *r = &T[n]; if (r->jump) continue;
        u32 ix[8], tg[8]; int a, b, c, d;
        if (tpredict(p, r->pc, &h, &a, &b, &c, &d, ix, tg) != r->tk) mis++;
        int k = nq % L; if (nq >= lag && lag > 0) { int o = (nq - lag) % L; tupdate(p, qpc[o], &qh[o], qtk[o], &seed); }
        qh[k] = h; qpc[k] = r->pc; qtk[k] = r->tk; nq++;
        if (lag == 0) tupdate(p, r->pc, &h, r->tk, &seed);
        hpush(&h, r->tk);
    }
    free(qh); free(qpc); free(qtk); return mis;
}
int main(int argc, char **argv) {
    load(argv[1]);
    long br = 0, brm = 0, jm = 0; for (long i = 0; i < NT; i++) { if (T[i].jump) jm += T[i].mis; else { br++; brm += T[i].mis; } }
    printf("trace %s: %ld control transfers, %ld conditional branches\n", argv[1], NT, br);
    printf("  hardware today: branch mispredicts %ld (%.2f%%), jump mispredicts %ld\n", brm, 100.0 * brm / br, jm);
    for (int g = 12; g <= 16; g += 2) { long m = run_gshare(g); printf("  gshare %2d-bit (%5.1f KB): %ld (%.2f%%)\n", g, (2 << g) / 8192.0, m, 100.0 * m / br); }
    struct { int nt, lb, lt, tb, minh, maxh; } cfg[] = {
        {4, 12, 10, 9, 4, 64}, {4, 13, 10, 10, 5, 80}, {5, 13, 10, 10, 4, 128}, {6, 13, 10, 11, 4, 160},
        {6, 13, 11, 11, 4, 200}, {7, 14, 11, 12, 4, 256}, {4, 12, 9, 9, 4, 48}, {3, 12, 10, 9, 4, 32} };
    for (unsigned c = 0; c < sizeof cfg / sizeof cfg[0]; c++) {
        Tage p; tinit(&p, cfg[c].nt, cfg[c].lb, cfg[c].lt, cfg[c].tb, cfg[c].minh, cfg[c].maxh);
        long m = run_tage(&p);
        double kb = ((2 << cfg[c].lb) + (double)cfg[c].nt * (1 << cfg[c].lt) * (3 + 2 + cfg[c].tb)) / 8192.0;
        printf("  TAGE %d tables x %4d, tag %2d, hist %d..%d (%5.1f KB): %ld (%.2f%%)\n", cfg[c].nt, 1 << cfg[c].lt, cfg[c].tb, cfg[c].minh, cfg[c].maxh, kb, m, 100.0 * m / br);
    }
    for (int lag = 0; lag <= 32; lag += 8) {
        Tage p; tinit(&p, 6, 13, 10, 11, 4, 160); long m = run_tage_lag(&p, lag);
        printf("  TAGE 6x1024 hist 4..160, update %2d branches late: %ld (%.2f%%)  hist lengths:", lag, m, 100.0 * m / br);
        for (int i = 0; i < 6; i++) printf(" %d", p.hl[i]); printf("\n");
    }
    if (argc > 2) return 0;
    for (int u = 0; u < 2; u++) printf("  indirect target cache 64 entries%s: %ld jump mispredicts\n", u ? " + history" : "", run_ind(6, u));
    return 0;
}
