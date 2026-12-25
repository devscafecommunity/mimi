package mimi;

import arc.Core;
import arc.ApplicationListener;
import arc.backend.headless.HeadlessApplication;
import arc.util.Log;
import mindustry.Vars;
import mindustry.core.Platform;
import mindustry.gen.Call;
import mindustry.net.Net;
import mindustry.net.NetworkIO;
import mindustry.net.Packets.ConnectPacket;
import mindustry.net.Packets.Connect;
import mindustry.net.Packets.Disconnect;
import mindustry.net.Packets.WorldStream;
import mindustry.net.Packets.StreamBegin;

import java.util.zip.InflaterInputStream;

import static mindustry.Vars.*;

/**
 * A headless Java process that joins a real Mindustry server as a genuine
 * network client (not through the mimi-gateway mod), using the game's own
 * packet/serialization classes against the game jar given on the classpath
 * at launch, not a hand-written reimplementation of the wire protocol.
 *
 * Deliberately bypasses mindustry.core.NetClient's own handlers for every
 * packet whose default logic touches the client UI (ui.loadfrag, ui.join,
 * scene labels...): none of that exists headless. Each override here keeps
 * only the part of NetClient's real logic that matters (load the world,
 * mark the client loaded, send the connect confirmation) and drops the
 * cosmetic parts, instead of trying to fake an entire UI layer.
 *
 * Canonical source: LyeZinho/mindustry-ia-inteface-mod, branch
 * feat/bot-client (the gateway mod's PlayerJoin hook there recognises a
 * player named "MiMi" and gives her a real unit instead of making her a
 * spectator). This is a copy kept in sync by hand so the `mindustry` module
 * (server.py's `join_game` tool) can compile and run it on its own, without
 * needing that other repository checked out.
 */
public class BotClient implements ApplicationListener{
    static String host = "127.0.0.1";
    static int port = 6567;
    static String name = "MiMi";

    public static void main(String[] args){
        if(args.length >= 1) host = args[0];
        if(args.length >= 2) port = Integer.parseInt(args[1]);

        Vars.platform = new Platform(){};
        Vars.net = new Net(platform.getNet());

        new HeadlessApplication(new BotClient(), Throwable::printStackTrace);
    }

    @Override
    public void init(){
        Core.settings.setDataDirectory(Core.files.local("config"));
        loadLocales = false;
        headless = true;

        Vars.loadSettings();
        Vars.init();

        // Net.java's own stream-reassembly code (not NetClient) checks
        // ui.loadfrag.showingProgress() on every single chunk of the world
        // download, unconditionally, before even checking whether the download
        // is complete — so without a working stub here, every chunk after the
        // first throws and the download can never finish, regardless of which
        // packet listeners are overridden below. UI's real constructor needs a
        // graphics backend we don't have, so it is allocated without running
        // it; only the one field actually touched (loadfrag, and its own bar)
        // is given real, harmless instances.
        try{
            var allocator = sun.misc.Unsafe.class.getDeclaredField("theUnsafe");
            allocator.setAccessible(true);
            var unsafe = (sun.misc.Unsafe)allocator.get(null);
            Vars.ui = (mindustry.core.UI)unsafe.allocateInstance(mindustry.core.UI.class);
            var frag = new mindustry.ui.fragments.LoadingFragment();
            var bar = frag.getClass().getDeclaredField("bar");
            bar.setAccessible(true);
            var barInstance = new mindustry.ui.Bar();
            barInstance.set(() -> "", () -> 0f, arc.graphics.Color.white);
            bar.set(frag, barInstance);
            var loadfrag = mindustry.core.UI.class.getField("loadfrag");
            loadfrag.set(Vars.ui, frag);
        }catch(ReflectiveOperationException e){
            throw new RuntimeException(e);
        }

        Vars.netClient = new mindustry.core.NetClient();
        Vars.player = mindustry.gen.Player.create();
        Vars.player.name = name;

        content.createBaseContent();
        content.init();

        Log.info("[BotClient] content loaded, connecting to @:@", host, port);

        net.handleClient(Connect.class, packet -> {
            Log.info("[BotClient] Connect event received, sending join");

            var c = new ConnectPacket();
            c.name = name;
            c.locale = "en";
            c.mods = new arc.struct.Seq<>();
            c.mobile = false;
            c.versionType = mindustry.core.Version.type;
            c.color = arc.graphics.Color.white.rgba();
            c.usid = "AAAAAAAAAAA=";
            c.uuid = "AAAAAAAAAAA=";

            net.send(c, true);
        });

        net.handleClient(Disconnect.class, packet -> Log.info("[BotClient] Disconnected: @", packet.reason));

        // NetClient's default StreamBegin handler only drives the loading-screen
        // progress bar: nothing here matters for a headless bot.
        net.handleClient(StreamBegin.class, packet -> Log.info("[BotClient] receiving a stream of @ bytes", packet.total));

        net.handleClient(WorldStream.class, data -> {
            Log.info("[BotClient] received world data: @ bytes", data.stream.available());
            NetworkIO.loadWorld(new InflaterInputStream(data.stream));

            // The essential part of NetClient.finishConnecting(), minus the UI
            // calls (ui.join.hide(), ui.loadfrag.hide()) that crash headless.
            state.set(mindustry.core.GameState.State.playing);
            net.setClientLoaded(true);
            Core.app.post(Call::connectConfirm);
            Log.info("[BotClient] joined. Groups.player.size()=@", mindustry.gen.Groups.player.size());
        });

        net.connect(host, port, () -> Log.info("[BotClient] connect() callback fired"));

        startControlServer();
    }

    // --- Control channel -------------------------------------------------
    // A minimal newline-delimited TCP protocol so an external decision maker
    // (MiMi's own decide() loop, today running against the mimi-gateway mod
    // for reading state) can tell this real network player what to do, one
    // command at a time, instead of the fixed circle+wall this spike started
    // with. Intentionally as small as the gateway's own protocol:
    //   MOVE <x> <y>            -- steer toward this world position
    //   BUILD <block> <x> <y>   -- queue one build plan at this tile
    //   STATUS                  -- one-line reply with position/building state
    private volatile float targetX = Float.NaN, targetY = Float.NaN;
    private final java.util.concurrent.ConcurrentLinkedQueue<String> pendingBuilds = new java.util.concurrent.ConcurrentLinkedQueue<>();

    private void startControlServer(){
        int controlPort = port + 1;
        new Thread(() -> {
            try(var server = new java.net.ServerSocket(controlPort)){
                Log.info("[BotClient] control channel listening on @", controlPort);
                while(true){
                    try(var socket = server.accept();
                        var in = new java.io.BufferedReader(new java.io.InputStreamReader(socket.getInputStream()));
                        var out = new java.io.PrintWriter(socket.getOutputStream(), true)){
                        String line;
                        while((line = in.readLine()) != null){
                            out.println(handleControlCommand(line.trim()));
                        }
                    }catch(Exception e){
                        Log.err("[BotClient] control connection error: @", e);
                    }
                }
            }catch(Exception e){
                Log.err("[BotClient] control server failed: @", e);
            }
        }, "bot-control").start();
    }

    private String handleControlCommand(String line){
        var parts = line.split("\\s+");
        if(parts.length == 0 || parts[0].isEmpty()) return "ERR empty command";
        try{
            switch(parts[0].toUpperCase()){
                case "MOVE" -> {
                    targetX = Float.parseFloat(parts[1]);
                    targetY = Float.parseFloat(parts[2]);
                    return "OK moving to " + targetX + "," + targetY;
                }
                case "BUILD" -> {
                    pendingBuilds.add(parts[1] + " " + parts[2] + " " + parts[3]);
                    return "OK build queued";
                }
                case "STATUS" -> {
                    if(player == null || player.unit() == null) return "OK not joined yet";
                    var u = player.unit();
                    return "OK x=" + u.x + " y=" + u.y + " building=" + u.updateBuilding() + " plans=" + u.plans.size;
                }
                default -> {
                    return "ERR unknown command " + parts[0];
                }
            }
        }catch(Exception e){
            return "ERR " + e;
        }
    }

    private int lastSent = 0;

    @Override
    public void update(){
        if(player == null || player.dead() || player.unit() == null) return;

        var unit = player.unit();

        // Movement: steer toward the latest MOVE target at a fixed speed,
        // reported every tick through Call.clientSnapshot -- the same packet
        // the real client sends to report its unit's position as
        // authoritative. Idle (no target yet) until the first MOVE arrives.
        if(!Float.isNaN(targetX)){
            float dx = targetX - unit.x, dy = targetY - unit.y;
            float dist = (float)Math.sqrt(dx * dx + dy * dy);
            if(dist > 4f){
                unit.x += dx / dist * 1.2f;
                unit.y += dy / dist * 1.2f;
            }
        }

        // Building: queue any BUILD commands received since the last tick
        // onto the unit's own plans queue, the same one a real client's
        // mouse-driven input would populate; the server's own building
        // system does the rest (consumes resources, takes real time).
        String buildCmd;
        while((buildCmd = pendingBuilds.poll()) != null){
            var fields = buildCmd.split(" ");
            var block = content.block(fields[0]);
            if(block == null){
                Log.warn("[BotClient] unknown block in BUILD command: @", fields[0]);
                continue;
            }
            int tx = Integer.parseInt(fields[1]), ty = Integer.parseInt(fields[2]);
            unit.plans.addLast(new mindustry.entities.units.BuildPlan(tx, ty, 0, block));
            unit.updateBuilding(true);
            Log.info("[BotClient] queued @ build plan at tile (@, @)", fields[0], tx, ty);
        }

        Call.clientSnapshot(
            lastSent++, unit.id, false,
            unit.x, unit.y, unit.x, unit.y,
            0f, 0f,
            0f, 0f, null,
            false, false, false, true,
            null, 0, unit.plans,
            unit.x, unit.y, 300f, 300f
        );
    }
}
