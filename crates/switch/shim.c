#include <errno.h>
#include <pthread.h>
#include <stdio.h>
#include <stdlib.h>
#include <switch.h>
#include <unistd.h>

void userAppInit(void) { socketInitializeDefault(); csrngInitialize(); plInitialize(PlServiceType_User); }
void userAppExit(void) { plExit(); csrngExit(); socketExit(); }

__attribute__((constructor)) static void errlog(void) {
    freopen("sdmc:/switch/fliks.log", "w", stderr);
    setvbuf(stderr, 0, _IONBF, 0);
}

static PadState pad;
void fx_init(void) { padConfigureInput(1, HidNpadStyleSet_NpadStandard); padInitializeDefault(&pad); }
u64 fx_keys(void) { padUpdate(&pad); return padGetButtonsDown(&pad); }
void *fx_window(void) { nwindowSetDimensions(nwindowGetDefault(), 1920, 1080); return nwindowGetDefault(); }
int fx_docked(void) { return appletGetOperationMode() == AppletOperationMode_Console; }

/* What std and ring expect and newlib lacks. */
long sysconf(int n) { return n == _SC_PAGESIZE ? 4096 : n == _SC_NPROCESSORS_ONLN ? 3 : -1; }
char *realpath(const char *p, char *o) { errno = ENOSYS; return 0; }
ssize_t getrandom(void *b, size_t n, unsigned f) { return R_SUCCEEDED(csrngGetRandomBytes(b, n)) ? (ssize_t)n : -1; }

/* libnx has 12 TLS slots and Rust takes one per thread_local!: every key goes behind one slot. */
#define NKEYS 512
static void (*g_dtor[NKEYS])(void *);
static unsigned g_nkeys = 1;
static pthread_key_t g_slot;
static pthread_once_t g_once = PTHREAD_ONCE_INIT;
int __real_pthread_key_create(pthread_key_t *, void (*)(void *));
void *__real_pthread_getspecific(pthread_key_t);
int __real_pthread_setspecific(pthread_key_t, const void *);

static void run_dtors(void *p) {
    void **v = p;
    __real_pthread_setspecific(g_slot, v);
    for (int r = 0; r < 4; r++) {
        int again = 0;
        for (unsigned i = 1; i < NKEYS; i++)
            if (v[i] && g_dtor[i]) { void *x = v[i]; v[i] = 0; g_dtor[i](x); again = 1; }
        if (!again) break;
    }
    __real_pthread_setspecific(g_slot, 0);
    free(v);
}
static void slot_init(void) { __real_pthread_key_create(&g_slot, run_dtors); }
int __wrap_pthread_key_create(pthread_key_t *k, void (*d)(void *)) {
    pthread_once(&g_once, slot_init);
    unsigned i = __atomic_fetch_add(&g_nkeys, 1, __ATOMIC_SEQ_CST);
    if (i >= NKEYS) return EAGAIN;
    g_dtor[i] = d;
    *k = i;
    return 0;
}
int __wrap_pthread_key_delete(pthread_key_t k) { g_dtor[k] = 0; return 0; }
void *__wrap_pthread_getspecific(pthread_key_t k) { void **v = __real_pthread_getspecific(g_slot); return v ? v[k] : 0; }
int __wrap_pthread_setspecific(pthread_key_t k, const void *x) {
    void **v = __real_pthread_getspecific(g_slot);
    if (!v) {
        if (!x) return 0;
        v = calloc(NKEYS, sizeof *v);
        if (!v) return ENOMEM;
        __real_pthread_setspecific(g_slot, v);
    }
    v[k] = (void *)x;
    return 0;
}

#ifdef RYUJINX
#include <fcntl.h>
#include <sys/socket.h>
/* A blocking or a large recv misbehaves in Ryujinx. */
ssize_t __real_recv(int, void *, size_t, int);
ssize_t __wrap_recv(int fd, void *b, size_t n, int f) {
    int nb = (f & MSG_DONTWAIT) || (fcntl(fd, F_GETFL, 0) & O_NONBLOCK);
    for (int w = 0;; w += 2) {
        ssize_t r = __real_recv(fd, b, n > 4096 ? 4096 : n, f | MSG_DONTWAIT);
        if (r >= 0 || nb || (errno != EAGAIN && errno != EWOULDBLOCK) || w > 15000) return r;
        svcSleepThread(2000000ULL);
    }
}
/* std toggles non-blocking mode with ioctl(FIONBIO), which Ryujinx ignores. */
int __real_ioctl(int, int, ...);
int __wrap_ioctl(int fd, int req, void *a) {
    if ((unsigned)req == 0x8004667eu) {
        int f = fcntl(fd, F_GETFL, 0);
        return fcntl(fd, F_SETFL, *(int *)a ? f | O_NONBLOCK : f & ~O_NONBLOCK);
    }
    return __real_ioctl(fd, req, a);
}
/* Its getaddrinfo leaves ai_socktype at 0. */
int __real_socket(int, int, int);
int __wrap_socket(int d, int t, int p) { return __real_socket(d, t & 0xff ? t : t | SOCK_STREAM, p); }
/* Its non-blocking connect says EAGAIN where std waits for EINPROGRESS. */
int __real_connect(int, const struct sockaddr *, socklen_t);
int __wrap_connect(int fd, const struct sockaddr *a, socklen_t n) {
    int r = __real_connect(fd, a, n);
    if (r < 0 && errno == EAGAIN) errno = EINPROGRESS;
    return r;
}
#endif
