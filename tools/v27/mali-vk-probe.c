#include <dlfcn.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <vulkan/vulkan.h>

int main(void) {
    void *lib = dlopen("/system/lib64/libvulkan.so", RTLD_NOW | RTLD_LOCAL);
    if (!lib) { fprintf(stderr, "dlopen libvulkan.so failed: %s\n", dlerror()); return 1; }
    PFN_vkGetInstanceProcAddr gipa = (PFN_vkGetInstanceProcAddr)dlsym(lib, "vkGetInstanceProcAddr");
    if (!gipa) { fprintf(stderr, "no vkGetInstanceProcAddr\n"); return 1; }

    PFN_vkCreateInstance createInst = (PFN_vkCreateInstance)gipa(NULL, "vkCreateInstance");
    PFN_vkEnumerateInstanceVersion enumVer = (PFN_vkEnumerateInstanceVersion)gipa(NULL, "vkEnumerateInstanceVersion");
    uint32_t instVer = VK_API_VERSION_1_0;
    if (enumVer) enumVer(&instVer);
    printf("Instance Vulkan version: %u.%u.%u\n",
           VK_VERSION_MAJOR(instVer), VK_VERSION_MINOR(instVer), VK_VERSION_PATCH(instVer));

    VkApplicationInfo app = { .sType = VK_STRUCTURE_TYPE_APPLICATION_INFO, .apiVersion = VK_API_VERSION_1_1 };
    VkInstanceCreateInfo ici = { .sType = VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO, .pApplicationInfo = &app };
    VkInstance inst = VK_NULL_HANDLE;
    VkResult r = createInst(&ici, NULL, &inst);
    if (r != VK_SUCCESS) { fprintf(stderr, "vkCreateInstance failed: %d\n", r); return 2; }

    PFN_vkEnumeratePhysicalDevices enumDevs = (PFN_vkEnumeratePhysicalDevices)gipa(inst, "vkEnumeratePhysicalDevices");
    PFN_vkGetPhysicalDeviceProperties getProps = (PFN_vkGetPhysicalDeviceProperties)gipa(inst, "vkGetPhysicalDeviceProperties");
    PFN_vkEnumerateDeviceExtensionProperties enumExts = (PFN_vkEnumerateDeviceExtensionProperties)gipa(inst, "vkEnumerateDeviceExtensionProperties");

    uint32_t n = 0;
    enumDevs(inst, &n, NULL);
    printf("Physical devices: %u\n", n);
    if (n == 0) return 3;
    VkPhysicalDevice *devs = calloc(n, sizeof(VkPhysicalDevice));
    enumDevs(inst, &n, devs);

    for (uint32_t i = 0; i < n; i++) {
        VkPhysicalDeviceProperties p;
        getProps(devs[i], &p);
        printf("GPU[%u]: %s (vendor=0x%x device=0x%x api=%u.%u.%u driver=0x%x)\n",
               i, p.deviceName, p.vendorID, p.deviceID,
               VK_VERSION_MAJOR(p.apiVersion), VK_VERSION_MINOR(p.apiVersion), VK_VERSION_PATCH(p.apiVersion),
               p.driverVersion);

        uint32_t ec = 0;
        enumExts(devs[i], NULL, &ec, NULL);
        VkExtensionProperties *exts = calloc(ec, sizeof(VkExtensionProperties));
        enumExts(devs[i], NULL, &ec, exts);
        printf("Device extensions (%u) [Venus-relevant]:\n", ec);
        const char *want[] = {
            "VK_EXT_external_memory_dma_buf",
            "VK_ANDROID_external_memory_android_hardware_buffer",
            "VK_KHR_external_memory_fd",
            "VK_KHR_external_semaphore_fd",
            "VK_KHR_external_fence_fd",
            "VK_EXT_image_drm_format_modifier",
            "VK_KHR_timeline_semaphore",
            "VK_KHR_synchronization2",
            "VK_KHR_dynamic_rendering",
            "VK_EXT_extended_dynamic_state",
            "VK_EXT_transform_feedback",
            "VK_KHR_sampler_ycbcr_conversion",
            NULL
        };
        for (int w = 0; want[w]; w++) {
            int found = 0;
            for (uint32_t j = 0; j < ec; j++) {
                if (strcmp(exts[j].extensionName, want[w]) == 0) { found = 1; break; }
            }
            printf("  %-52s : %s\n", want[w], found ? "YES" : "NO");
        }
        free(exts);
    }
    free(devs);
    return 0;
}