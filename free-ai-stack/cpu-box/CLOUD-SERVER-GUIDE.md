# Set up the OSminiAI free cloud server (guide for any AI)

You are an AI helping a person set up a **free cloud server**: a small free Linux computer at Oracle that keeps their OSminiAI agents and switchboard (router) running while their PC is off. Use plain words with the person. Do every step yourself except the ones marked **PERSON**.

## Rules
- Never ask the person to paste a password, private key, card number or API key into chat. Never print one.
- Never create the Oracle account, never type card details, never upgrade to a paid Oracle account.
- No agent moves unless the person picks it. Private, 18+ or local-only agents are never picked by default. If the person picks one, show this warning once: "This agent and its data will leave this PC, and the cloud provider's rules apply." Then move it only if they still say yes.
- Moving or bringing back an agent needs the person's approval (**PERSON** says yes).
- Never copy AI keys to the server unless the person says yes (then add --copy-keys).
- Do not open any port on the server except SSH (22). Everything else stays on 127.0.0.1 and is reached through a private tunnel.
- Do not add fake load to stop Oracle reclaiming an idle server.

## Before you start
- You need Python 3 (Windows: python or py) and the OpenSSH client (ssh and ssh-keygen). On Windows, OpenSSH Client is under Settings > Optional features.
- On Windows use python instead of python3 if needed.
- If the person's agents are not found later, OSminiAI may keep its data in another folder. Pass --home <that folder> before the command name, for example: python3 cpu-box/cloud-server.py --home <folder> agents

All commands run on the person's PC, inside the free-ai-stack folder.

## Steps

1. Make the sign-in key (skip this if a key for this server already exists):
   python3 cpu-box/cloud-server.py prepare

   It prints the PUBLIC key. The private key stays on the PC. If a key already exists, prepare keeps it and prints its public half again.

2. **PERSON**: create an Oracle Cloud account at https://signup.cloud.oracle.com (if they do not have one) and pass its card/identity check. The home region matters; free servers only run there.

3. **PERSON**: in Oracle Cloud, create the server: Compute > Instances > Create instance.
   - Image: change the default Oracle Linux image to **Canonical Ubuntu 24.04** (the normal image, not Minimal).
   - Shape: **Ampere**, VM.Standard.A1.Flex, 2 OCPUs and 12 GB memory (1 OCPU and 6 GB also works if there is no capacity).
   - Add SSH keys: choose **Paste public keys** and paste the PUBLIC key from step 1 (or the existing key's public half).
   - Networking: keep **Assign a public IPv4 address** on. The default network already allows SSH (port 22).
   - If Oracle says "Out of capacity", try another availability domain or wait and try again later.
   - When it is running, copy the **Public IP address** from the instance page.

4. Install (safe to run again if it stops halfway):
   python3 cpu-box/cloud-server.py install --address <server ip> --user ubuntu --yes

   If the private key is stored somewhere other than the default place, add: --key <path to private key>
   To copy the cloud AI keys from this PC's free-ai-stack/.env, add --copy-keys, but only after the person says yes.

   This copies a clean kit (never the PC's .env or private files), sends the OSminiAI program, starts the services and runs a self-test.
   Oracle's free server uses an Arm processor. From v1.9.16 there is an official Linux ARM64 download, osminiai-v<version>-linux-arm64.tar.gz. If no Arm program is found in cpu-box/bin/ or given with --binary <path>, the install downloads the latest official release and checks it against the release's SHA256SUMS.txt before sending it. Use --no-download to skip that. The Linux ARM64 build needs Ubuntu 24.04 or newer. If no program can be found or downloaded, the install says so and only the switchboard runs, and agents cannot run there. Tell the person and stop before step 6.

5. Check:
   python3 cpu-box/cloud-server.py test
   python3 cpu-box/cloud-server.py status

   In test, every PASS/FAIL line should say PASS, the agents service must be listed, and "Cloud lanes" should name at least one lane. In status, each service should say running or active.

6. See which agents can move:
   python3 cpu-box/cloud-server.py agents

   Nothing is moved until the person picks it. Lines that say "can move if you choose it" are private, 18+ or local-only agents; show the warning from the rules if the person picks one.

7. **PERSON** picks and approves, then move an agent:
   python3 cpu-box/cloud-server.py move --agent "<name>" --yes

   The agent keeps its permissions. It pauses on the PC so it never runs in both places. Chat history and workspace files are not copied. If the agent is waiting for an approval on the PC, finish that first.
   An agent that used the private model (local-private) cannot reach that model from the server. After moving it, open the cloud dashboard (step 9) and change its model to a cloud lane such as reason-smart.

8. Give the agent work on the server:
   python3 cpu-box/cloud-server.py queue --agent "<name>" --message "<job>"
   python3 cpu-box/cloud-server.py jobs

   Queued jobs run on the server even when the PC is off. A job can take a minute; run jobs again until it shows done. Results are collected when the PC connects again. If a job says waiting-approval, the person approves it in the cloud dashboard (step 9).

9. To use the cloud dashboard in a browser:
   python3 cpu-box/cloud-server.py open

   Leave that terminal open while using the browser, then press Ctrl+C to close the tunnel. Open http://127.0.0.1:7431 for the cloud agents dashboard. The cloud switchboard is at http://127.0.0.1:4001/v1; apps calling it need the server's switchboard password, which stays on the server and is not shown.

10. Bring an agent back (**PERSON** approves): python3 cpu-box/cloud-server.py bring-back --agent "<name>" --yes
11. Stop: python3 cpu-box/cloud-server.py stop
    Start again: python3 cpu-box/cloud-server.py start
12. Remove (**PERSON** approves): python3 cpu-box/cloud-server.py remove --yes
    Do this BEFORE the Oracle server is deleted, so agents and their cloud chats come back first. Agents on the server come back to the PC. Afterwards, **PERSON** may delete the instance in Oracle Cloud.

## If something goes wrong
- "did not accept the sign-in key": the public key was not pasted when the server was created, or the user name is not ubuntu (Oracle Linux uses opc).
- "Could not reach the server": check the IP address and that SSH (port 22) is allowed in the network's security list.
- "sign-in key is missing": the private key is not where install expects it. Use --key <path>, or restore it from a backup. Do not make a new key for an existing server.
- Agents answer with a model error: the server has no cloud AI key. After the person says yes, run install again with --copy-keys --yes.
- See recent server messages: python3 cpu-box/cloud-server.py logs

## Limits to tell the person
- Oracle Always Free Arm: 2 OCPUs and 12 GB memory in total, 200 GB storage, home region only, no graphics card.
- Oracle may reclaim a free server that is idle for 7 days (CPU, network and memory all very low). Keep copies of finished work on the PC.
- Team messages: the Team hub is the dashboard on the PC. While the PC is off, Team messages sent to the PC are not delivered. Use queued jobs for work that must run while the PC is off.

## Linux spare computer over Tailscale

A Linux spare computer that is on your Tailscale network can be installed or repaired with the same installer, using its Tailscale address (starts with 100.) instead of a public IP: `python3 cpu-box/cloud-server.py install --address 100.x.y.z --user <login name> --yes`. The spare needs SSH turned on and the public key from `prepare`. This keeps the connection private. Not yet tested on a real spare computer.

Other server choices and moving files between servers are in [servers/SERVERS.md](../servers/SERVERS.md).
