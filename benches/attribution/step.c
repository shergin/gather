// Records the address of every instruction one thread executes between trace_begin() and
// trace_end() (macOS on arm64 only).
//
// The process steps itself: a second thread receives the traced thread's single-step
// exceptions on a Mach port, notes the program counter and arms the next step. No debugger,
// no privilege. Writes $STEP_OUT (the addresses, 64 bits each, in order) and $STEP_OUT.sym
// (one line per distinct address: address, instruction, load address of its image, image, symbol).
#include <dlfcn.h>
#include <mach/mach.h>
#include <mach/exception.h>
#include <pthread.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define MAX_STEPS (64u << 20)

static mach_port_t traced, port;
static uint64_t *steps;
static size_t count;
static volatile int stopping;

static void check(kern_return_t kr, const char *what) {
    if (kr != KERN_SUCCESS) {
        fprintf(stderr, "step: %s: %s\n", what, mach_error_string(kr));
        abort();
    }
}

static void arm(int on) {
    arm_debug_state64_t state;
    mach_msg_type_number_t n = ARM_DEBUG_STATE64_COUNT;
    check(thread_get_state(traced, ARM_DEBUG_STATE64, (thread_state_t)&state, &n), "get debug state");
    state.__mdscr_el1 = on ? state.__mdscr_el1 | 1 : state.__mdscr_el1 & ~1ull;
    check(thread_set_state(traced, ARM_DEBUG_STATE64, (thread_state_t)&state, ARM_DEBUG_STATE64_COUNT), "set debug state");
}

typedef struct {
    mach_msg_header_t head;
    char body[1024];
} Request;

typedef struct {
    mach_msg_header_t head;
    NDR_record_t ndr;
    kern_return_t code;
} Reply;

// Goes on after the trace has ended: a step that was already armed may still report.
static void *serve(void *unused) {
    (void)unused;
    for (;;) {
        Request request;
        check(mach_msg(&request.head, MACH_RCV_MSG, 0, sizeof request, port, MACH_MSG_TIMEOUT_NONE, MACH_PORT_NULL), "receive");
        if (!stopping) {
            arm_thread_state64_t state;
            mach_msg_type_number_t n = ARM_THREAD_STATE64_COUNT;
            check(thread_get_state(traced, ARM_THREAD_STATE64, (thread_state_t)&state, &n), "get state");
            if (count == MAX_STEPS) {
                fprintf(stderr, "step: too many steps\n");
                abort();
            }
            steps[count++] = (uint64_t)arm_thread_state64_get_pc(state);
        }
        arm(!stopping);
        // The rights the message carried (thread and task) are only this process's own.
        Reply reply = {0};
        reply.head.msgh_bits = MACH_MSGH_BITS(MACH_MSGH_BITS_REMOTE(request.head.msgh_bits), 0);
        reply.head.msgh_remote_port = request.head.msgh_remote_port;
        reply.head.msgh_size = sizeof reply;
        reply.head.msgh_id = request.head.msgh_id + 100;
        memcpy(&reply.ndr, &NDR_record, sizeof reply.ndr);
        reply.code = KERN_SUCCESS;
        check(mach_msg(&reply.head, MACH_SEND_MSG, sizeof reply, 0, MACH_PORT_NULL, MACH_MSG_TIMEOUT_NONE, MACH_PORT_NULL), "reply");
    }
}

void trace_begin(void) {
    steps = malloc(MAX_STEPS * sizeof *steps);
    traced = mach_thread_self();
    check(mach_port_allocate(mach_task_self(), MACH_PORT_RIGHT_RECEIVE, &port), "allocate a port");
    check(mach_port_insert_right(mach_task_self(), port, port, MACH_MSG_TYPE_MAKE_SEND), "make a send right");
    check(thread_set_exception_ports(traced, EXC_MASK_BREAKPOINT, port, (int)(EXCEPTION_DEFAULT | MACH_EXCEPTION_CODES), ARM_THREAD_STATE64), "set the exception port");
    pthread_t server;
    pthread_create(&server, NULL, serve, NULL);
    // The first step is the return from the call that arms it.
    arm(1);
}

static int by_address(const void *a, const void *b) {
    uint64_t x = *(const uint64_t *)a, y = *(const uint64_t *)b;
    return (x > y) - (x < y);
}

__attribute__((noinline)) void trace_end(void) {
    stopping = 1;
    __asm__ volatile("nop\nnop\nnop\nnop");
    const char *path = getenv("STEP_OUT");
    char symbols[4096];
    snprintf(symbols, sizeof symbols, "%s.sym", path);
    FILE *out = fopen(path, "wb"), *sym = fopen(symbols, "w");
    if (!out || !sym) {
        fprintf(stderr, "step: cannot write %s\n", path);
        abort();
    }
    fwrite(steps, sizeof *steps, count, out);
    fclose(out);
    qsort(steps, count, sizeof *steps, by_address);
    for (size_t i = 0; i < count; i++) {
        if (i && steps[i] == steps[i - 1]) continue;
        Dl_info info = {0};
        dladdr((void *)steps[i], &info);
        fprintf(sym, "%#llx\t%#x\t%p\t%s\t%s\n", steps[i], *(uint32_t *)steps[i], info.dli_fbase, info.dli_fname ? info.dli_fname : "?", info.dli_sname ? info.dli_sname : "?");
    }
    fclose(sym);
    fprintf(stderr, "traced %zu instructions\n", count);
}
