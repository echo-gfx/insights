#ifndef INSIGHTS_TRACY_CAPSTONE_STUB_H
#define INSIGHTS_TRACY_CAPSTONE_STUB_H

/*
 * Minimal stub for Capstone disassembly symbols referenced exclusively by
 * tracy::Worker::ProcessCodeTransfer(). Returning CS_ERR_ARCH from cs_open()
 * triggers upstream Tracy's built-in early return (`if (rval != CS_ERR_OK) return;`),
 * allowing unmodified upstream TracyWorker.cpp to compile without linking Capstone.
 */

#include <stddef.h>
#include <stdint.h>

typedef size_t csh;

typedef enum cs_err {
    CS_ERR_OK = 0,
    CS_ERR_ARCH = 1
} cs_err;

typedef enum cs_arch {
    CS_ARCH_ARM = 0,
    CS_ARCH_ARM64 = 1,
    CS_ARCH_AARCH64 = 1,
    CS_ARCH_X86 = 3
} cs_arch;

typedef enum cs_mode {
    CS_MODE_ARM = 0,
    CS_MODE_32 = 4,
    CS_MODE_64 = 8
} cs_mode;

typedef enum cs_opt_type {
    CS_OPT_DETAIL = 2
} cs_opt_type;

typedef enum cs_opt_value {
    CS_OPT_ON = 3
} cs_opt_value;

typedef enum cs_group_type {
    CS_GRP_JUMP = 1,
    CS_GRP_CALL = 2
} cs_group_type;

typedef enum x86_op_type {
    X86_OP_IMM = 2
} x86_op_type;

typedef enum arm_op_type {
    ARM_OP_IMM = 2
} arm_op_type;

typedef enum arm64_op_type {
    ARM64_OP_IMM = 2,
    AARCH64_OP_IMM = 2
} arm64_op_type;

typedef struct cs_x86_op {
    x86_op_type type;
    int64_t imm;
} cs_x86_op;

typedef struct cs_x86 {
    uint8_t op_count;
    cs_x86_op operands[8];
} cs_x86;

typedef struct cs_arm_op {
    arm_op_type type;
    int32_t imm;
} cs_arm_op;

typedef struct cs_arm {
    uint8_t op_count;
    cs_arm_op operands[8];
} cs_arm;

typedef struct cs_arm64_op {
    arm64_op_type type;
    int64_t imm;
} cs_arm64_op;

typedef struct cs_arm64 {
    uint8_t op_count;
    cs_arm64_op operands[8];
} cs_arm64;

typedef struct cs_detail {
    uint8_t groups[8];
    uint8_t groups_count;
    cs_x86 x86;
    cs_arm arm;
    cs_arm64 arm64;
    cs_arm64 aarch64;
} cs_detail;

typedef struct cs_insn {
    uint64_t address;
    cs_detail* detail;
} cs_insn;

static inline cs_err cs_open(cs_arch arch, cs_mode mode, csh* handle) {
    (void)arch;
    (void)mode;
    if (handle) *handle = 0;
    return CS_ERR_ARCH;
}

static inline cs_err cs_option(csh handle, cs_opt_type type, size_t value) {
    (void)handle;
    (void)type;
    (void)value;
    return CS_ERR_OK;
}

static inline size_t cs_disasm(
    csh handle,
    const uint8_t* code,
    size_t code_size,
    uint64_t address,
    size_t count,
    cs_insn** insn
) {
    (void)handle;
    (void)code;
    (void)code_size;
    (void)address;
    (void)count;
    if (insn) *insn = NULL;
    return 0;
}

static inline void cs_free(cs_insn* insn, size_t count) {
    (void)insn;
    (void)count;
}

static inline cs_err cs_close(csh* handle) {
    if (handle) *handle = 0;
    return CS_ERR_OK;
}

#endif
