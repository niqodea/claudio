//! Builds main.c into `ghostty-engine`, linked to libghostty-vt from the Ghostty source two
//! folders up, where ./install-test-deps puts this folder, as Ghostty builds its own examples.
//! Ref: https://github.com/ghostty-org/ghostty/tree/v1.4.0/example/c-vt-static

const std = @import("std");

pub fn build(b: *std.Build) void {
    const module = b.createModule(.{
        .target = b.standardTargetOptions(.{}),
        .optimize = b.standardOptimizeOption(.{}),
    });
    module.addCSourceFiles(.{ .files = &.{"main.c"} });
    module.addCMacro("GHOSTTY_STATIC", "");
    const version = b.option([]const u8, "version", "The version of the Ghostty source") orelse
        @panic("the engine needs -Dversion, the version of the Ghostty source");
    module.addCMacro("GHOSTTY_VERSION", b.fmt("\"{s}\"", .{version}));
    module.linkLibrary(b.dependency("ghostty", .{}).artifact("ghostty-vt-static"));
    b.installArtifact(b.addExecutable(.{ .name = "ghostty-engine", .root_module = module }));
}
