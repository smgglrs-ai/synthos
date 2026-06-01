#ifndef RANDOMBYTES_H
#define RANDOMBYTES_H
#include <stdint.h>
#include <stddef.h>

#define randombytes PQCRYPTO_RUST_randombytes
int randombytes(uint8_t *buf, size_t n);

#endif
