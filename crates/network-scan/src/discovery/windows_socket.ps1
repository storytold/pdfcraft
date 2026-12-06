# Share the system mDNS port with Windows DNS Client. Rust supplies DNS questions over stdin
# and interprets the returned datagrams. Only multicast responses are passed back.
$ErrorActionPreference = 'Stop'
$udp = $null
try {
    if ($ExecutionContext.SessionState.LanguageMode -ne 'FullLanguage') {
        Write-Output 'ERROR Windows PowerShell policy restricts network discovery. Select an installed scanner or enter its IP address.'
        exit 1
    }
    $group = [Net.IPAddress]::Parse('224.0.0.251')
    $destination = [Net.IPEndPoint]::new($group, 5353)
    $udp = [Net.Sockets.UdpClient]::new([Net.Sockets.AddressFamily]::InterNetwork)
    $udp.ExclusiveAddressUse = $false
    $udp.Client.SetSocketOption([Net.Sockets.SocketOptionLevel]::Socket, [Net.Sockets.SocketOptionName]::ReuseAddress, $true)
    try { $udp.Client.Bind([Net.IPEndPoint]::new([Net.IPAddress]::Any, 5353)) }
    catch [Net.Sockets.SocketException] { $udp.Client.Bind([Net.IPEndPoint]::new([Net.IPAddress]::Any, 0)) }
    $udp.Client.SetSocketOption([Net.Sockets.SocketOptionLevel]::IP, [Net.Sockets.SocketOptionName]::MulticastTimeToLive, 255)
    $udp.Client.SetSocketOption([Net.Sockets.SocketOptionLevel]::IP, [Net.Sockets.SocketOptionName]::PacketInformation, $true)
    $buffer = [byte[]]::new(9001)
    $interfaces = @(
        foreach ($nic in [Net.NetworkInformation.NetworkInterface]::GetAllNetworkInterfaces()) {
            if ($nic.OperationalStatus -ne 'Up' -or !$nic.SupportsMulticast -or $nic.NetworkInterfaceType -eq 'Loopback') { continue }
            foreach ($entry in $nic.GetIPProperties().UnicastAddresses) {
                if ($entry.Address.AddressFamily -ne 'InterNetwork') { continue }
                try { $udp.JoinMulticastGroup($group, $entry.Address); $entry.Address } catch [Net.Sockets.SocketException] { continue }
            }
        }
    )
    if (!$interfaces.Count) { throw 'No active multicast interface.' }
    $packets = [Collections.Generic.List[byte[]]]::new()
    while ($null -ne ($line = [Console]::ReadLine())) {
        if (!$line.Length) { continue }
        $bytes = [byte[]]::new($line.Length / 2)
        for ($i=0; $i -lt $bytes.Length; $i++) { $bytes[$i] = [Convert]::ToByte($line.Substring($i * 2, 2), 16) }
        if ($udp.Client.LocalEndPoint.Port -ne 5353) {
            $bytes[$bytes.Length - 2] = $bytes[$bytes.Length - 2] -bor 128
        }
        $packets.Add($bytes)
    }
    $clock = [Diagnostics.Stopwatch]::StartNew()
    $nextSend = 0
    $nextHeartbeat = 0
    $received = 0
    $sent = $false
    while ($clock.ElapsedMilliseconds -lt 1700 -and $received -lt 256) {
        if ($clock.ElapsedMilliseconds -ge $nextSend -and $nextSend -lt 1500) {
            foreach ($ip in $interfaces) {
                try {
                    $udp.Client.SetSocketOption([Net.Sockets.SocketOptionLevel]::IP, [Net.Sockets.SocketOptionName]::MulticastInterface, $ip.GetAddressBytes())
                    foreach ($packet in $packets) { [void]$udp.Send($packet, $packet.Length, $destination); $sent = $true }
                } catch [Net.Sockets.SocketException] { continue }
            }
            $nextSend += 1000
        }
        if ($udp.Client.Poll(40000, [Net.Sockets.SelectMode]::SelectRead)) {
            $peer = [Net.IPEndPoint]::new([Net.IPAddress]::Any, 0)
            $flags = [Net.Sockets.SocketFlags]::None
            $info = [Net.Sockets.IPPacketInformation]::new()
            try { $count = $udp.Client.ReceiveMessageFrom($buffer, 0, $buffer.Length, [ref]$flags, [ref]$peer, [ref]$info) }
            catch [Net.Sockets.SocketException] { if ($_.Exception.SocketErrorCode -eq 'MessageSize') { continue }; throw }
            if ($peer.Port -eq 5353 -and $count -ge 12 -and $count -le 9000 -and ($buffer[2] -band 128)) {
                [Console]::WriteLine(('{0}:{1}' -f $info.Interface, [BitConverter]::ToString($buffer, 0, $count).Replace('-', '')))
                $received++
            }
        }
        if ($clock.ElapsedMilliseconds -ge $nextHeartbeat) { [Console]::WriteLine(); $nextHeartbeat += 120 }
    }
    if (!$sent) { throw "Could not send scanner discovery queries on any interface." }
} catch {
    [Console]::WriteLine('ERROR ' + $_.Exception.Message)
    exit 1
} finally { if ($udp) { $udp.Dispose() } }
