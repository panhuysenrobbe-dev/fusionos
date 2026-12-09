/* minimal declarations for riscv-tests env/v (its string.c provides the definitions); the toolchain here has no libc headers */
#ifndef FUSION_SHIM_STRING_H
#define FUSION_SHIM_STRING_H
#include <stddef.h>
void *memcpy(void *, const void *, size_t);
void *memset(void *, int, size_t);
int memcmp(const void *, const void *, size_t);
size_t strlen(const char *);
int strcmp(const char *, const char *);
char *strcpy(char *, const char *);
#endif
