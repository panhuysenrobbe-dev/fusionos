// Drive rtl/fx_fpu.v directly with reference vectors (tools/fpref.py); compare result + flags bit-exactly.
#include "Vfx_fpu.h"
#include "verilated.h"
#include <cstdio>
#include <cstring>
#include <map>
#include <string>
int main(int argc, char **argv) {
  Verilated::commandArgs(argc, argv);
  Vfx_fpu *t = new Vfx_fpu;
  auto tick = [&]() { t->clk = 0; t->eval(); t->clk = 1; t->eval(); };
  t->rst = 1; t->start = 0; t->ack = 0; t->kill = 0; tick(); tick(); t->rst = 0;
  FILE *fp = fopen(argv[1], "r"); char line[256]; long n = 0, bad = 0, cyc = 0;
  std::map<std::string, long> badby, cnt;
  while (fgets(line, sizeof line, fp)) {
    unsigned ins, rm, ef; unsigned long long a, b, c, x, er;
    if (sscanf(line, "%x %u %llx %llx %llx %llx %llx %x", &ins, &rm, &a, &b, &c, &x, &er, &ef) != 8) continue;
    t->ins = ins; t->rm = rm; t->fa = a; t->fb = b; t->fc = c; t->xa = x; t->start = 1; tick(); t->start = 0;
    int k = 0; while (!t->done && k < 200) { tick(); k++; } cyc += k + 1;
    unsigned op = ins & 0x7F, f5 = ins >> 27, d = (ins >> 25) & 1;
    char key[32]; snprintf(key, sizeof key, "%s%02x.%c rm%u", op == 0x53 ? "op" : "fma", op == 0x53 ? f5 : op, d ? 'd' : 's', rm);
    cnt[key]++;
    if (t->res != er || t->flags != ef || !t->done) {
      bad++; badby[key]++;
      if (bad <= 25) printf("MISMATCH %s -> got %016llx/%02x\n", strtok(line, "\n"), (unsigned long long)t->res, t->flags);
    }
    t->ack = 1; tick(); t->ack = 0; n++;
  }
  printf("fx_fpu: %ld vectors, %ld mismatches, %.1f cycles/op avg\n", n, bad, (double)cyc / n);
  for (auto &kv : badby) printf("  %-14s %ld / %ld\n", kv.first.c_str(), kv.second, cnt[kv.first]);
  delete t; return bad != 0;
}
