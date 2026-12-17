package cn.rotor.watch;

import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import java.nio.charset.StandardCharsets;
import java.util.*;
import java.util.regex.*;

/** RCAN v1, legacy can_rx lines, UART and optional raw mirror. No device commands. */
final class Traffic {
    static final class Frame {
        String source;
        long us, seq, seen, count, session, periodUs;
        int bus,id,flags,dlc;
        boolean text;
        byte[] bytes;
        boolean fd(){return (flags&4)!=0;}
        String key(){return source+"/"+bus+"/"+id+"/"+(flags&7)+"/"+text;}
    }
    static final class Serial {
        long total,packets,seen;
        String source;
        final byte[] ring=new byte[512];
        int end,size;
        float[] channels;
        void add(String ip, byte[] b,int n,long now,boolean main){
            if(!ip.equals(source)) {size=0;end=0;}
            source=ip; total+=n;packets++;seen=now;
            for(int i=Math.max(0,n-ring.length);i<n;i++){
                ring[end]=b[i];end=(end+1)%ring.length;
            }
            size=Math.min(ring.length,size+n);
            channels=null;
            if(main && n>=8 && n%4==0 && b[n-4]==0 && b[n-3]==0 && (b[n-2]&255)==128 && (b[n-1]&255)==127){
                ByteBuffer buf=ByteBuffer.wrap(b).order(ByteOrder.LITTLE_ENDIAN);
                channels=new float[Math.min(16,n/4-1)];
                for(int i=0;i<channels.length;i++)channels[i]=buf.getFloat();
            }
        }
        byte[] tail(int limit){
            int len=Math.min(size,limit);
            byte[] out=new byte[len];
            for(int i=0;i<len;i++)out[i]=ring[(end+ring.length-len+i)%ring.length];
            return out;
        }
    }
    static final class Session {long id,seq;}
    final Map<String,Session> sessions=new LinkedHashMap<>();
    final LinkedHashMap<String,Frame> latest=new LinkedHashMap<>(64,.75f,true);
    final ArrayDeque<Frame> trace=new ArrayDeque<>();
    final Serial main=new Serial(),mirror=new Serial();
    long fd,classic,invalid,gaps,late,duplicates,lastMs,received;
    String lastSource="";
    private final Pattern legacy=Pattern.compile("can_rx,id=0x([0-9a-fA-F]{1,8}),len=([0-9]{1,2}),fd=([01]),brs=([01]),data=([0-9a-fA-F ]*)");
    synchronized void ingest(int port,String ip,byte[] bytes,int n,long now) {
        if(n<=0 || n>bytes.length)return;
        if(port==1343){
            if(!rcan(ip,bytes,n,now)){invalid++;return;}
        } else if(port==1340) {
            if(!textCan(ip,bytes,n,now)) main.add(ip,bytes,n,now,true);
        } else if(port==1344) mirror.add(ip,bytes,n,now,false);
        else return;
        lastSource=ip;lastMs=now;received++;
    }
    private void record(Frame f) {
        if(f.fd())fd++; else classic++;
        String key=f.key();
        Frame prev=latest.put(key,f);
        if(prev!=null && prev.session==f.session && f.us>prev.us)f.periodUs=f.us-prev.us;
        f.count=prev==null || prev.session!=f.session ? 1:prev.count+1;
        if(latest.size()>64)latest.remove(latest.keySet().iterator().next());
        trace.addFirst(f);
        if(trace.size()>12)trace.removeLast();
    }
    private boolean rcan(String ip,byte[] b,int n,long now){
        if(n<16 || b[0]!='R'||b[1]!='C'||b[2]!='A'||b[3]!='N'||b[4]!=1)return false;
        ByteBuffer in=ByteBuffer.wrap(b,0,n).order(ByteOrder.LITTLE_ENDIAN);
        int count=in.getShort(6)&65535;
        if(count==0 || count>(n-16)/20)return false;
        long session=in.getInt(8)&0xffffffffL, no=in.getInt(12)&0xffffffffL;
        // Check the complete packet before exposing any frame or advancing sequence counters.
        int p=16;
        for(int i=0;i<count;i++){
            if(n-p<20)return false;
            int len=b[p+19]&255;
            if(len>64 || p+20+len>n)return false;
            p+=20+len;
        }
        if(p!=n)return false;
        Session s=sessions.get(ip);
        if(s==null||s.id!=session){
            s=new Session();s.id=session;s.seq=no;
            sessions.put(ip,s);
            if(sessions.size()>32)sessions.remove(sessions.keySet().iterator().next());
        } else {
            long step=(no-s.seq)&0xffffffffL;
            if(step==0)duplicates++;
            else if(step>=0x80000000L)late++;
            else { gaps+=step-1;s.seq=no; }
        }
        in.position(16);
        for(int i=0;i<count;i++){
            Frame f=new Frame();
            f.source=ip;f.seen=now;f.session=session;
            f.us=in.getLong();f.seq=in.getInt()&0xffffffffL;f.id=in.getInt();
            f.bus=in.get()&255;f.flags=in.get()&255;f.dlc=in.get()&255;
            int len=in.get()&255;
            if((f.flags&2)!=0){f.bytes=new byte[0];in.position(in.position()+len);}
            else {f.bytes=new byte[len];in.get(f.bytes);}
            record(f);
        }
        return true;
    }
    private boolean textCan(String ip,byte[] b,int n,long now) {
        if(n<32 || n>280 || b[0]!='c' || b[1]!='a' || b[2]!='n' || b[3]!='_')return false;
        Matcher m=legacy.matcher(new String(b,0,n,StandardCharsets.US_ASCII).trim());
        if(!m.matches())return false;
        Frame f=new Frame();
        f.id=(int)Long.parseLong(m.group(1),16);
        f.dlc=Integer.parseInt(m.group(2));
        f.flags=(Integer.parseInt(m.group(3))<<2)|(Integer.parseInt(m.group(4))<<3);
        f.source=ip;f.seen=now;f.text=true;
        String data=m.group(5).trim();
        String[] parts=data.isEmpty()?new String[0]:data.split(" +");
        if(parts.length>64 || (parts.length>0 && parts.length!=f.dlc))return false;
        f.bytes=new byte[parts.length];
        for(int i=0;i<parts.length;i++){
            if(parts[i].length()!=2)return false;
            f.bytes[i]=(byte)Integer.parseInt(parts[i],16);
        }
        record(f);return true;
    }
    static String hex(byte[] b,int columns){
        String alphabet="0123456789ABCDEF";
        StringBuilder out=new StringBuilder();
        for(int i=0;i<b.length;i++){
            if(i>0)out.append(i%columns==0?'\n':' ');
            out.append(alphabet.charAt((b[i]&255)>>4)).append(alphabet.charAt(b[i]&15));
        }
        return out.toString();
    }
}
