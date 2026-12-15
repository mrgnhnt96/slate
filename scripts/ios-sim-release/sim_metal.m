// Lets a Flutter engine built for iPhone draw with Impeller on an iOS
// simulator. scripts/ios-sim-release.sh builds it into
// SlateSimMetal.framework, next to the simulator builds of the engine's
// shader libraries, and makes Runner load it.
//
// The release engine carries Impeller's shader libraries compiled for
// iPhone GPUs, and the simulator refuses to make pipelines from them. The
// same engine revision ships them compiled for the simulator inside its
// simulator slice. When Impeller makes a library, this hands Metal the
// simulator build with the same functions instead.
//
// The simulator also says it supports MTLGPUFamilyApple2 but can't read a
// render target in a shader (framebuffer fetch), which Impeller takes that
// family to mean. The engine's own simulator build hard-codes "no" there;
// this answers no for that family.
#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#import <dlfcn.h>
#import <objc/runtime.h>

typedef id<MTLLibrary> (*NewLibraryFn)(id, SEL, dispatch_data_t, NSError **);
typedef BOOL (*SupportsFamilyFn)(id, SEL, MTLGPUFamily);

static NewLibraryFn newLibrary;
static SupportsFamilyFn supportsFamily;
// Simulator library bytes by their sorted function names.
static NSDictionary<NSString *, NSData *> *simulatorLibraries;

static NSString *FunctionNames(id<MTLLibrary> library) {
  return [[library.functionNames sortedArrayUsingSelector:@selector(compare:)]
      componentsJoinedByString:@","];
}

static id<MTLLibrary> Make(id device, NSData *bytes, NSError **error) {
  dispatch_data_t data = dispatch_data_create(bytes.bytes, bytes.length, NULL,
                                              DISPATCH_DATA_DESTRUCTOR_DEFAULT);
  return newLibrary(device, @selector(newLibraryWithData:error:), data, error);
}

static id<MTLLibrary> NewLibraryWithData(id self, SEL _cmd, dispatch_data_t data, NSError **error) {
  id<MTLLibrary> library = newLibrary(self, _cmd, data, error);
  if (library == nil) return nil;
  NSData *simulator = simulatorLibraries[FunctionNames(library)];
  if (simulator == nil) return library;
  return Make(self, simulator, error) ?: library;
}

static BOOL SupportsFamily(id self, SEL _cmd, MTLGPUFamily family) {
  if (family == MTLGPUFamilyApple2) return NO;
  return supportsFamily(self, _cmd, family);
}

__attribute__((constructor)) static void Install(void) {
  id<MTLDevice> device = MTLCreateSystemDefaultDevice();
  if (device == nil) return;
  Class cls = [device class];
  Method make = class_getInstanceMethod(cls, @selector(newLibraryWithData:error:));
  Method family = class_getInstanceMethod(cls, @selector(supportsFamily:));
  if (make == NULL || family == NULL) return;
  newLibrary = (NewLibraryFn)method_getImplementation(make);

  Dl_info info;
  if (dladdr((const void *)Install, &info) == 0) return;
  NSString *dir = [@(info.dli_fname) stringByDeletingLastPathComponent];
  NSMutableDictionary *libraries = [NSMutableDictionary dictionary];
  for (NSString *name in [NSFileManager.defaultManager contentsOfDirectoryAtPath:dir error:nil]) {
    if (![name.pathExtension isEqualToString:@"metallib"]) continue;
    NSData *bytes = [NSData dataWithContentsOfFile:[dir stringByAppendingPathComponent:name]];
    id<MTLLibrary> library = bytes ? Make(device, bytes, nil) : nil;
    if (library != nil) libraries[FunctionNames(library)] = bytes;
  }
  simulatorLibraries = libraries;

  method_setImplementation(make, (IMP)NewLibraryWithData);
  supportsFamily = (SupportsFamilyFn)method_setImplementation(family, (IMP)SupportsFamily);
}
