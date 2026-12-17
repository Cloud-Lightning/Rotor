package cn.rotor.watch;

import android.app.Activity;
import android.graphics.Typeface;
import android.os.Bundle;
import android.os.SystemClock;
import android.view.View;
import android.widget.LinearLayout;
import android.widget.ScrollView;
import android.widget.TextView;
import java.nio.charset.StandardCharsets;
import java.util.Locale;

public final class Monitor extends Activity {
    private final Traffic data = new Traffic();
    private Receiver receiver;
    private LinearLayout layout;
    private TextView status, stats, uart, mirror, frames;
    private long lastCount = -1;
    private int dp(int n) {
        return Math.round(n * getResources().getDisplayMetrics().density);
    }
    private TextView line(String value, int size, boolean mono) {
        TextView view = new TextView(this);
        view.setTextSize(size);
        view.setTextColor(0xff171717);
        view.setTypeface(mono ? Typeface.MONOSPACE : Typeface.DEFAULT,
                         size >= 18 ? Typeface.BOLD : Typeface.NORMAL);
        view.setPadding(0, dp(size >= 18 ? 20 : 6), 0, dp(4));
        view.setText(value);
        layout.addView(view);
        return view;
    }
    private void divider() {
        View rule = new View(this);
        rule.setBackgroundColor(0xffdddddd);
        LinearLayout.LayoutParams params = new LinearLayout.LayoutParams(-1, dp(1));
        params.topMargin = dp(16);
        layout.addView(rule, params);
    }
    @Override public void onCreate(Bundle saved) {
        super.onCreate(saved);
        ScrollView scroll = new ScrollView(this);
        scroll.setBackgroundColor(0xfffafafa);
        layout = new LinearLayout(this);
        layout.setOrientation(LinearLayout.VERTICAL);
        scroll.addView(layout);
        scroll.setOnApplyWindowInsetsListener((v, insets) -> {
            layout.setPadding(dp(18)+insets.getSystemWindowInsetLeft(), insets.getSystemWindowInsetTop(),
                    dp(18)+insets.getSystemWindowInsetRight(), dp(28)+insets.getSystemWindowInsetBottom());
            return insets;
        });
        line("Rotor   /   现场监看", 24, false);
        status = line("等待数据", 14, false);
        status.setTextColor(0xff555555);
        divider();
        line("总线概况", 18, false);
        stats = line("", 14, false);
        divider();
        line("串口", 18, false);
        uart = line("", 13, true);
        mirror = line("", 13, true);
        divider();
        line("最近报文", 18, false);
        frames = line("", 13, true);
        setContentView(scroll);
    }
    private String serial(Traffic.Serial serial, String title) {
        if(serial.total == 0) return title + "  ·  等待数据";
        byte[] bytes = serial.tail(48);
        StringBuilder out = new StringBuilder(title).append("  ·  ").append(serial.total).append(" B\n");
        if (serial.channels != null) {
            for (int i=0; i<serial.channels.length; i++) {
                out.append(String.format(Locale.ROOT,"CH%d %.3f  ",i+1,serial.channels[i]));
            }
        } else {
            String text = new String(bytes, StandardCharsets.UTF_8).trim();
            if (!text.isEmpty() && text.indexOf('\ufffd')<0 && !text.matches("(?s).*[\\x00-\\x08\\x0E-\\x1F].*"))
                out.append(text);
        }
        return out.append("\n").append(Traffic.hex(bytes,8)).toString();
    }
    private final Runnable render = new Runnable() {
        public void run() {
            if (receiver == null) return;
            long now = SystemClock.elapsedRealtime();
            StringBuilder header = new StringBuilder();
            synchronized(data) {
                if (data.received == 0) header.append("等待设备镜像 · UDP 1340 / 1343 / 1344");
                else header.append(data.lastSource).append("   ·   ").append(
                    now-data.lastMs < 2000 ? "接收中" : "已停更 "+(now-data.lastMs)/1000+" 秒");
                for (int i=0;i<Receiver.PORTS.length;i++) {
                    String state = receiver.state(i);
                    if(state!=null && !state.equals("ok")) header.append("\n端口 ").append(Receiver.PORTS[i]).append(" 不可用");
                }
                if (lastCount != data.received + data.invalid) {
                    lastCount = data.received + data.invalid;
                    stats.setText("经典 CAN   "+data.classic+" 帧      CAN FD   "+data.fd+" 帧\n"+
                        "包序号缺口 "+data.gaps+"    重复 "+data.duplicates+"    迟到 "+data.late+"    无效 "+data.invalid);
                    uart.setText(serial(data.main,"UDP 1340"));
                    mirror.setVisibility(data.mirror.total>0 ? View.VISIBLE : View.GONE);
                    if(data.mirror.total>0) mirror.setText(serial(data.mirror,"RAW 1344"));
                    StringBuilder rows = new StringBuilder();
                    for (Traffic.Frame f:data.trace) {
                        rows.append(String.format(Locale.ROOT,"%s%s  0x%03X  %d B  ×%d\n",
                            f.fd()?"FD":"CAN",(f.flags&8)!=0?" BRS":"",f.id,f.bytes.length,f.count));
                        if(f.periodUs>0) rows.append(String.format(Locale.ROOT,"周期 %.3f ms\n",f.periodUs/1000.));
                        rows.append((f.flags&2)!=0?"远程帧":Traffic.hex(f.bytes,8)).append("\n\n");
                    }
                    frames.setText(rows.length()>0?rows:"等待 CAN 报文");
                }
            }
            status.setText(header);
            status.postDelayed(this,250);
        }
    };
    @Override protected void onStart() {
        super.onStart();
        receiver = new Receiver(data);
        receiver.start();
        status.post(render);
    }
    @Override protected void onStop() {
        status.removeCallbacks(render);
        receiver.close();
        receiver=null;
        super.onStop();
    }
}
