#define _GNU_SOURCE
#include <dlfcn.h>
#include <errno.h>
#include <stdarg.h>
#include <stddef.h>
#include <sys/prctl.h>

#ifndef PR_SET_PTRACER
#define PR_SET_PTRACER 0x59616d61
#endif

#ifndef PR_SET_PTRACER_ANY
#define PR_SET_PTRACER_ANY ((unsigned long)-1)
#endif

typedef int (*prctl_fn_t)(int option, ...);

static prctl_fn_t real_prctl_ptr = NULL;

static prctl_fn_t resolve_real_prctl(void) {
    prctl_fn_t fn = __atomic_load_n(&real_prctl_ptr, __ATOMIC_ACQUIRE);
    if (fn != NULL) {
        return fn;
    }
    fn = (prctl_fn_t)dlsym(RTLD_NEXT, "prctl");
    if (fn != NULL) {
        __atomic_store_n(&real_prctl_ptr, fn, __ATOMIC_RELEASE);
    }
    return fn;
}

/*
 * Intercept prctl() so libraries like libcrashpad_client.so cannot overwrite
 * PR_SET_PTRACER_ANY with crashpad_handler's PID or clear PR_SET_DUMPABLE.
 */
int prctl(int option, ...) {
    va_list ap;
    va_start(ap, option);
    unsigned long a2 = va_arg(ap, unsigned long);
    unsigned long a3 = va_arg(ap, unsigned long);
    unsigned long a4 = va_arg(ap, unsigned long);
    unsigned long a5 = va_arg(ap, unsigned long);
    va_end(ap);

    prctl_fn_t fn = resolve_real_prctl();
    if (fn == NULL) {
        errno = ENOSYS;
        return -1;
    }
    if (option == PR_SET_PTRACER) {
        return fn(PR_SET_PTRACER, PR_SET_PTRACER_ANY, 0UL, 0UL, 0UL);
    }
    if (option == PR_SET_DUMPABLE && a2 == 0UL) {
        return fn(PR_SET_DUMPABLE, 1UL, 0UL, 0UL, 0UL);
    }
    return fn(option, a2, a3, a4, a5);
}

/*
 * Allow same-UID sibling processes (e.g. `wx init` / `wx key extract` inside
 * the container) to read /proc/<pid>/mem even on Linux hosts where Yama
 * kernel.yama.ptrace_scope = 1 and without granting CAP_SYS_PTRACE.
 */
__attribute__((constructor)) static void allow_same_uid_ptracer(void) {
    prctl_fn_t fn = resolve_real_prctl();
    if (fn == NULL) {
        return;
    }
    fn(PR_SET_DUMPABLE, 1UL, 0UL, 0UL, 0UL);
    fn(PR_SET_PTRACER, PR_SET_PTRACER_ANY, 0UL, 0UL, 0UL);
}
