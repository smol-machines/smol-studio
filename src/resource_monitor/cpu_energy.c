#include <CoreFoundation/CFNumber.h>
#include <IOKit/IOKitLib.h>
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


static int64_t battery_number(io_service_t battery, CFStringRef key) {
    CFTypeRef value = IORegistryEntryCreateCFProperty(battery, key, kCFAllocatorDefault, 0);
    int64_t result = 0;
    if (value) {
        if (CFGetTypeID(value) == CFNumberGetTypeID())
            CFNumberGetValue((CFNumberRef)value, kCFNumberSInt64Type, &result);
        CFRelease(value);
    }
    return result;
}

// Approximate full-charge energy from the pack's learned capacity (mAh) and voltage (mV).
// Capacity is available on either power source. Zero indicates a missing or unsupported gauge.
double studio_battery_capacity_wh(void) {
    io_service_t battery = IOServiceGetMatchingService(MACH_PORT_NULL, IOServiceMatching("AppleSmartBattery"));
    if (!battery) return 0;
    int64_t mah = battery_number(battery, CFSTR("AppleRawMaxCapacity"));
    int64_t mv = battery_number(battery, CFSTR("Voltage"));
    IOObjectRelease(battery);
    return mah > 0 && mv > 0 ? (double)mah * mv / 1e6 : 0;
}
