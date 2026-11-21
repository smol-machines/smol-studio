#include <libproc.h>
#include <stdint.h>
#include <sys/resource.h>

// Use the SDK layout; older kernels can reject this flavor at runtime.
uint64_t studio_cpu_energy_nj(int pid) {
#ifdef RUSAGE_INFO_V6
    struct rusage_info_v6 usage = {0};
    if (proc_pid_rusage(pid, RUSAGE_INFO_V6, (rusage_info_t *)&usage) == 0)
        return usage.ri_energy_nj;
#endif
    return UINT64_MAX;
}
