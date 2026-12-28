// What `if #available` in Swift and @available in C call. It is in Apple's compiler runtime, which only Xcode has.
#include <stdbool.h>
#include <stdint.h>

struct build_version { uint32_t platform, version; };
extern bool _availability_version_check(uint32_t count, struct build_version versions[]);

int32_t __isPlatformVersionAtLeast(uint32_t platform, uint32_t major, uint32_t minor, uint32_t patch) {
  struct build_version wanted = {platform, major << 16 | minor << 8 | patch};
  return _availability_version_check(1, &wanted);
}
