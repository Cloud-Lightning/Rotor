package cn.rotor.watch;

import java.net.*;
import java.io.IOException;
import java.util.concurrent.atomic.AtomicReferenceArray;

/** One receive-only socket per port. Closing a socket wakes a blocked receive. */
final class Receiver implements AutoCloseable {
    static final int[] PORTS = {1343,1340,1344};
    private final DatagramSocket[] sockets = new DatagramSocket[PORTS.length];
    private final AtomicReferenceArray<String> states = new AtomicReferenceArray<>(PORTS.length);
    private final Traffic data;
    private volatile boolean stopped;

    Receiver(Traffic traffic) { data=traffic; }
    void start() {
        for(int i=0;i<PORTS.length;i++){
            final int slot=i;
            new Thread(()->listen(slot),"rx-"+PORTS[slot]).start();
        }
    }
    String state(int i) { return states.get(i); }
    private void listen(int i) {
        int port=PORTS[i];
        try (DatagramSocket socket = new DatagramSocket(null)) {
            synchronized(this) {
                if(stopped) return;
                sockets[i]=socket;
                socket.bind(new InetSocketAddress(port));
            }
            try { socket.setReceiveBufferSize(1024*1024); } catch(SocketException ignored) {}
            byte[] buf=new byte[65535];
            DatagramPacket pkt=new DatagramPacket(buf,buf.length);
            states.set(i,"ok");
            while(!stopped) {
                pkt.setLength(buf.length);
                socket.receive(pkt);
                if(!stopped) data.ingest(port,pkt.getAddress().getHostAddress(),buf,pkt.getLength(),android.os.SystemClock.elapsedRealtime());
            }
        } catch(IOException | SecurityException ex) {
            if(!stopped) states.set(i,ex.getClass().getSimpleName());
        }
    }
    @Override public synchronized void close() {
        stopped=true;
        for(DatagramSocket socket:sockets) if(socket!=null) socket.close();
    }
}
