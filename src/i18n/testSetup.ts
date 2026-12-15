import { beforeAll } from "vitest";
import { ensureLocaleLoaded } from "./index";

// 词典按语种动态加载（线上首屏只带当前语种）。单测里 `t()` 需要同步取到任意语种，
// 因此在每个测试文件启动前把三份词典都预加载进缓存；`setGlobalLocale` 之后即可断言。
beforeAll(async () => {
  await Promise.all([
    ensureLocaleLoaded("zh-CN"),
    ensureLocaleLoaded("zh-TW"),
    ensureLocaleLoaded("en"),
  ]);
});
