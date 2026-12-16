koipy 3.0.2 (2026-12-16)

### 测试相关

* 修复多后端联测时，speedScheduling 配置没有生效的问题
* 访客测试和普通测试使用相同的默认参数，测速线程数、测试时长和延迟测试地址等设置对访客同样生效。
* 修复realtime指令参数未生效。测速时会自动显示实时结果，仍可通过按钮随时切换。

### 订阅转换

* 修复开启内置订阅转换后，单条 Trojan 节点链接无法测试的问题。
* 改进了 Mieru、VLESS、Hysteria 2 等节点的转换，修复部分节点转换后丢失 XHTTP 参数的问题。
* 修复使用 nocvt 或在规则中开启 disableSubCvt 后，仍会转换订阅或使用已转换缓存的问题。
* 测试时不再从机器人所在机器的本地路径读取订阅文件，可直接发送订阅文件并回复测试指令。

### 机器人设置

* 修复防拉群模式不生效的问题。开启 antiGroup 后，非管理员将机器人拉入群组时，机器人会自动退群。
* 修复严格模式不生效的问题。开启 strictMode 后，只有发起人和管理员可操作对应按钮，测试时也会过滤不支持的节点类型。
* 修复 echoLimit 对按钮不生效的问题。按钮的响应间隔为消息响应间隔的一半。
* 修复开启 protectContent 后测试图片仍可转发的问题。访客模式不支持图片保护，开启后改为发送文字摘要。

### 配置相关

* 规则中的开关留空或填 null 时继承全局设置，填 true 或 false 可单独开启或关闭。
* 配置热重载后，新任务会使用新的runtime配置，已开始的任务不受影响。
* 移除未生效的 slaveConfig.geoClustering、network.socks5Proxy、image.speedEndColorSwitch、image.color.background.speedTitle 和 image.color.background.topoTitle，旧配置中的这些项可以删除。



* 节点筛选的正则表达式无效时，机器人会提示错误并取消测试，避免误测全部节点。
* 加快了大批量节点的订阅转换和筛选，转为 Clash Meta YAML 时尤其明显。
